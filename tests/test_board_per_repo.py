"""per-repo 테스트/회귀 경로 + cwd 교체 지점 단위 테스트 (T-0058·ADR-0014).

ADR-0014 의 실 엔진 개조 — multi-PM 모델에서 회귀가 multi-PM 루트(코드 없음)의 단일 `test_cmd` 를
`cwd=REPO` 로 돌던 갭(spike §8-4 c) 해소. 이 파일이 검증하는 계약:

  1. **areas.md 신 스키마** `| repo | prefix | git | test_cmd | owner |` 파싱 +
     구 스키마 `| prefix | area | owner |` 하위호환 (헤더-인식 파서).
  2. **`_test_cmd` per-repo 해소** — 활성 prefix 의 areas.md 행 test_cmd → solo 로 대체
     (local.conf test_cmd → pytest -q).
  3. **회귀 cwd 교체 지점** `_regression_cwd` — 주입(`--cwd`) 시 그 경로, 미주입 시 REPO.

**hermetic 필수**: board.py 의 경로 전역(`AREAS_FILE`·`LOCAL_CONF`·`REPO` 등)은 import
시점에 실 repo 절대경로로 고정된다 — tmp 프로젝트로 monkeypatch 재지정해 실 루트의
areas.md·local.conf 를 절대 읽거나 쓰지 않는다 (test_board_multipm.py 의 패턴 동류).
"""
from __future__ import annotations
from pm_engine.domain import areas_rules
from pm_engine.infra import git, pm_paths, areas_store
from pm_engine.app import worktree_pool
from pm_engine.infra import pm_paths

import importlib.util
import shutil
from pathlib import Path

import pytest
from pm_engine.infra import areas_store, lease_store, python_env
from pm_engine.app import areas_lint, regression

from pm_engine.app import areas_registry
from pm_engine.infra import areas_store
from pm_engine.infra import fs
from pm_engine.cli import board_lint

REPO = Path(__file__).resolve().parents[1]
TOOLS = REPO / ".project_manager" / "tools"
REAL_AREAS = REPO / ".project_manager" / "areas.md"


def _area_owner(board, repo):
    """areas.md 그 repo 행의 `area_owner` — 미등록·빈 값·구 스키마면 None.

    엔진의 repo-키 조회는 prefix 기준 후임(`_ticket_area_owner`)으로 대체돼 제품에서 빠졌다.
    쓰기 결과(cmd_init·areas_append·areas_set_cell)를 값으로 확인하려는 이 파일의 단언을
    위해 여기서 직접 읽는다.
    """
    _header, rows = areas_store._parse_areas(pm_paths.home_at(board.REPO))
    for row in rows:
        if row.get("repo") == repo:
            return row.get("area_owner") or None
    return None


def _load_board():
    """board.py 를 (패키지 아님) importlib 로 경로 로드 — test_board_multipm 과 동일."""
    spec = importlib.util.spec_from_file_location("board", TOOLS / "board.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


@pytest.fixture
def board(tmp_path, monkeypatch):
    """fresh board 모듈 + areas/local.conf/REPO 전역을 tmp 로 재지정한 hermetic 인스턴스.

    board.py 의 경로 전역은 import 시점에 실 REPO 기준으로 굳는다 — 함수 scope 로 매
    테스트마다 새로 로드해 setattr 로 tmp 에 묶는다. 이로써 실 루트의 areas.md·local.conf
    를 절대 건드리지 않는다.
    """
    pm = tmp_path / ".project_manager"
    pm.mkdir(parents=True, exist_ok=True)
    (pm / ".local").mkdir(parents=True, exist_ok=True)  # board_lock 의 lock 파일 위치
    mod = _load_board()
    overrides = {'REPO': tmp_path}
    for name, val in overrides.items():
        monkeypatch.setattr(mod, name, val)
    # ADR-0040: id_prefix 세션 유도(→ session_name → env $PM_SESSION_NAME)가 _test_cmd 해소에
    # 끼므로, 실 PM 세션 env 가 hermetic 테스트로 새지 않게 제거(기록/local.conf 만이 세션 소스).
    monkeypatch.delenv("PM_SESSION_NAME", raising=False)
    monkeypatch.delenv("CLAUDE_SESSION_NAME", raising=False)
    mod._tmp = tmp_path
    return mod


def _patch_atomic_replace(monkeypatch, module, fake):
    """엔진이 원자 교체에 **실제로 부르는** 함수(`file_lock.atomic_replace`)를 대역으로 바꾼다.

    `os.replace` 는 그 함수의 POSIX 분기 구현 세부다 — Windows 분기는 Win32 rename 이라
    `os.replace` 에 건 주입을 지나지 않는다. 관측 지점이 엔진의 호출 지점과 같아야 두 OS 에서
    같은 성질이 고정된다. 엔진 패키지가 쓰는 공용 모듈(`pm_engine.infra.fs`)에 건다.
    반환값은 그 공용 모듈 — 실패 주입이 Windows 분기와 같은 예외 클래스
    (`AtomicReplaceError`·`OSError` 서브클래스)를 쓸 수 있다.
    """
    override = fs
    monkeypatch.setattr(override, "atomic_replace", fake)
    return override


# per-repo 스키마 (ADR-0014·base 없음 — T-0075 이전): | repo | prefix | git | test_cmd | owner |
_NEW_SCHEMA = (
    "# Area Registry\n\n"
    "| repo | prefix | git | test_cmd | owner |\n"
    "|---|---|---|---|---|\n"
    "| service-a | PAY | git@github.com:me/a.git | pytest -q | alice |\n"
    "| service-b | ACC | git@github.com:me/b.git | go test ./... | bob |\n"
)

# 등록 repo 1개 스키마 — areas 층의 count-based prefix 유도(등록 prefix 정확히 1개)를 준비한다.
# 엔진은 세션 토큰을 분해하지 않으므로 areas 다음 층 기대값은 이 등록 1개에서 나온다(T-0962).
_SERVICE_A_ONLY = (
    "# Area Registry\n\n"
    "| repo | prefix | git | test_cmd | owner |\n"
    "|---|---|---|---|---|\n"
    "| service-a | PAY | git@github.com:me/a.git | pytest -q | alice |\n"
)
_SERVICE_B_ONLY = (
    "# Area Registry\n\n"
    "| repo | prefix | git | test_cmd | owner |\n"
    "|---|---|---|---|---|\n"
    "| service-b | ACC | git@github.com:me/b.git | go test ./... | bob |\n"
)

# base 스키마 (T-0075): | repo | prefix | git | test_cmd | owner | base |
_BASE_SCHEMA = (
    "# Area Registry\n\n"
    "| repo | prefix | git | test_cmd | owner | base |\n"
    "|---|---|---|---|---|---|\n"
    "| service-a | PAY | git@github.com:me/a.git | pytest -q | alice | develop |\n"
    "| service-b | ACC | git@github.com:me/b.git | go test ./... | bob |  |\n"
)

# 신 스키마 (T-0076): | repo | prefix | git | test_cmd | owner | base | protected |
_PROTECTED_SCHEMA = (
    "# Area Registry\n\n"
    "| repo | prefix | git | test_cmd | owner | base | protected |\n"
    "|---|---|---|---|---|---|---|\n"
    "| service-a | PAY | git@github.com:me/a.git | pytest -q | alice | develop | main,develop |\n"
    "| service-b | ACC | git@github.com:me/b.git | go test ./... | bob |  |  |\n"
)

# 구 스키마 (ADR-0005·멀티-CLONE): | prefix | area | owner |
_OLD_SCHEMA = (
    "# Area Registry\n\n"
    "| prefix | area | owner |\n"
    "|---|---|---|\n"
    "| PAY | 결제 | alice |\n"
    "| ACC | 정산 | bob |\n"
)

# 신 스키마 (T-0161·ADR-0033 ③): | … | protected | area_owner |
_AREA_OWNER_SCHEMA = (
    "# Area Registry\n\n"
    "| repo | prefix | git | test_cmd | owner | base | protected | area_owner |\n"
    "|---|---|---|---|---|---|---|---|\n"
    "| service-a | PAY | git@github.com:me/a.git | pytest -q | alice | develop | main | alice |\n"
    "| service-b | ACC | git@github.com:me/b.git | go test ./... | bob |  |  |  |\n"
)


# ════════════════════════════════════════════════════════════════════════
# areas.md 신 스키마 파싱 (헤더-인식)
# ════════════════════════════════════════════════════════════════════════

def test_parse_areas_new_schema_maps_columns(board):
    """신 스키마 파싱 — 헤더로 칼럼명→값을 매핑한다 (repo/prefix/git/test_cmd/owner)."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_NEW_SCHEMA, encoding="utf-8")
    header, rows = areas_store._parse_areas(pm_paths.home_at(board.REPO))
    assert header == ["repo", "prefix", "git", "test_cmd", "owner"]
    assert len(rows) == 2
    assert rows[0] == {
        "repo": "service-a", "prefix": "PAY",
        "git": "git@github.com:me/a.git", "test_cmd": "pytest -q", "owner": "alice",
    }
    assert rows[1]["test_cmd"] == "go test ./..."


def test_parse_areas_absent_registry_is_empty(board):
    """areas.md 부재 → ([], [])."""
    assert areas_store._parse_areas(pm_paths.home_at(board.REPO)) == ([], [])


def test_areas_row_for_prefix_resolves_active_repo(board):
    """활성 prefix 의 행을 반환한다 (per-repo 해소의 기반)."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_NEW_SCHEMA, encoding="utf-8")
    row = areas_store._areas_row_for_prefix(pm_paths.home_at(board.REPO), "ACC")
    assert row is not None and row["repo"] == "service-b"
    assert areas_store._areas_row_for_prefix(pm_paths.home_at(board.REPO), "NOPE") is None


# ── 구 스키마 하위호환 ────────────────────────────────────────────────────

def test_registered_prefixes_new_schema(board):
    """신 스키마에서 prefix 칼럼(2번째)을 헤더로 찾아 수집한다."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_NEW_SCHEMA, encoding="utf-8")
    assert areas_store.registered_prefixes(pm_paths.home_at(board.REPO)) == {"PAY", "ACC"}


def test_registered_prefixes_old_schema_backcompat(board):
    """구 스키마(prefix 칼럼 1번째)도 그대로 수집된다 — 하위호환."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_OLD_SCHEMA, encoding="utf-8")
    assert areas_store.registered_prefixes(pm_paths.home_at(board.REPO)) == {"PAY", "ACC"}


def test_parse_areas_old_schema_missing_columns_empty(board):
    """구 스키마 행엔 test_cmd 칼럼이 없으므로 dict 에 그 키가 없다(누락=빈 값 대체 대상)."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_OLD_SCHEMA, encoding="utf-8")
    _header, rows = areas_store._parse_areas(pm_paths.home_at(board.REPO))
    assert rows[0]["prefix"] == "PAY"
    assert "test_cmd" not in rows[0]          # 구 스키마엔 칼럼 자체가 없음
    assert rows[0].get("test_cmd") is None     # → per-repo 해소가 솔로로 대체


# ════════════════════════════════════════════════════════════════════════
# areas_append — 신 스키마 write (per-repo 칼럼)
# ════════════════════════════════════════════════════════════════════════

def test_areas_append_writes_new_schema_header(board):
    """부재 시 신 스키마 헤더 생성 + 행 append (repo/prefix/git/test_cmd/owner)."""
    areas_registry.areas_append(pm_paths.home_at(board.REPO), "PAY", "결제", "alice",
                       repo="service-a", git="git@x:a.git", test_cmd="pytest -q")
    text = pm_paths.areas_file(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8")
    assert "| repo | prefix | git | test_cmd | owner |" in text
    assert "| service-a | PAY | git@x:a.git | pytest -q | alice |" in text
    assert areas_store.registered_prefixes(pm_paths.home_at(board.REPO)) == {"PAY"}
    row = areas_store._areas_row_for_prefix(pm_paths.home_at(board.REPO), "PAY")
    assert row["repo"] == "service-a" and row["test_cmd"] == "pytest -q"


def test_areas_append_legacy_call_fills_empty_repo_columns(board):
    """기존 positional 호출(prefix, area, owner)도 동작 — repo=prefix·git/test_cmd 빈 값.

    cmd_init 의 기존 호출 시그니처 하위호환. area 칼럼은 신 스키마에 없어 무시한다.
    """
    areas_registry.areas_append(pm_paths.home_at(board.REPO), "PAY", "결제", "alice")
    row = areas_store._areas_row_for_prefix(pm_paths.home_at(board.REPO), "PAY")
    assert row["repo"] == "PAY"        # repo 미지정 → prefix 를 repo 명으로
    assert row["git"] == ""
    assert row["test_cmd"] == ""        # 빈 값 → per-repo 해소가 솔로로 대체
    assert row["owner"] == "alice"


def test_areas_append_appends_without_duplicate_header(board):
    """두 번째 등록은 헤더 재생성 없이 행만 추가한다."""
    areas_registry.areas_append(pm_paths.home_at(board.REPO), "PAY", "결제", "alice", repo="a", test_cmd="pytest -q")
    areas_registry.areas_append(pm_paths.home_at(board.REPO), "ACC", "정산", "bob", repo="b", test_cmd="go test ./...")
    text = pm_paths.areas_file(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8")
    assert text.count("| repo | prefix | git | test_cmd | owner | base |") == 1
    assert areas_store.registered_prefixes(pm_paths.home_at(board.REPO)) == {"PAY", "ACC"}


# ════════════════════════════════════════════════════════════════════════
# areas.md base 칼럼 (T-0075) — 파싱·하위호환·areas_append·_repo_base
# ════════════════════════════════════════════════════════════════════════

def test_parse_areas_base_schema_maps_base_column(board):
    """신 스키마 파싱 — base 칼럼을 헤더로 매핑한다 (T-0075)."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_BASE_SCHEMA, encoding="utf-8")
    header, rows = areas_store._parse_areas(pm_paths.home_at(board.REPO))
    assert header == ["repo", "prefix", "git", "test_cmd", "owner", "base"]
    assert rows[0]["base"] == "develop"   # 명시 base
    assert rows[1]["base"] == ""          # 빈 base(부분 등록) → _repo_base None 으로 대체


def test_parse_areas_old_schema_has_no_base_key(board):
    """base 칼럼 없는 per-repo 레지스트리(T-0075 이전) → 행 dict 에 base 키 없음(하위호환)."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_NEW_SCHEMA, encoding="utf-8")
    _header, rows = areas_store._parse_areas(pm_paths.home_at(board.REPO))
    assert "base" not in rows[0]          # 칼럼 자체가 없음
    assert rows[0].get("base") is None     # → _repo_base None 으로 대체(worktree 현행 bare HEAD)


def test_areas_append_writes_base_column(board):
    """areas_append(base=) → base 칼럼에 기록 + 신 스키마 헤더 생성 (T-0075)."""
    areas_registry.areas_append(pm_paths.home_at(board.REPO), "PAY", "", "alice",
                       repo="service-a", git="git@x:a.git", test_cmd="pytest -q",
                       base="develop")
    text = pm_paths.areas_file(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8")
    assert "| repo | prefix | git | test_cmd | owner | base |" in text
    assert "| service-a | PAY | git@x:a.git | pytest -q | alice | develop |" in text
    row = areas_store._areas_row_for_prefix(pm_paths.home_at(board.REPO), "PAY")
    assert row["base"] == "develop"


def test_areas_append_base_default_empty(board):
    """areas_append(base 미지정) → base 칼럼 빈 값 (부분 등록·하위호환·_repo_base None 으로 대체)."""
    areas_registry.areas_append(pm_paths.home_at(board.REPO), "PAY", "", "alice", repo="service-a", test_cmd="pytest -q")
    row = areas_store._areas_row_for_prefix(pm_paths.home_at(board.REPO), "PAY")
    assert row["base"] == ""               # base 미지정 → 빈 칼럼
    assert areas_store._repo_base(pm_paths.home_at(board.REPO), "service-a") is None   # 빈 값 → None 으로 대체


def test_repo_base_resolves_from_areas(board):
    """_repo_base(repo) → areas.md 그 repo 의 base 브랜치 (T-0075)."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_BASE_SCHEMA, encoding="utf-8")
    assert areas_store._repo_base(pm_paths.home_at(board.REPO), "service-a") == "develop"


def test_areas_append_base_to_old_header_preserves_base(board):
    """업그레이드 프로젝트(구 5칸 헤더) + areas_append(base=) → base 유실 0 (codex T-0075 검사).

    T-0075 이전 areas.md(헤더에 base 칼럼 없음)에 `repo add --base` 가 6칸 row 를 append 하면
    헤더는 5칸 그대로다. 파서가 헤더 길이만큼만 매핑하면 6번째(base) 셀이 유실돼 worktree add 가
    base 를 못 쓴다 → `_parse_areas` 가 헤더 넘는 셀을 canonical 칼럼으로 이어 매핑해 보존한다.
    """
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_NEW_SCHEMA, encoding="utf-8")   # 구 5칸 per-repo 헤더(base 없음)
    areas_registry.areas_append(pm_paths.home_at(board.REPO), "ORD", "", "carol",
                       repo="service-c", git="git@x:c.git", test_cmd="pytest -q",
                       base="develop")
    # 헤더는 5칸 그대로지만 append 된 6칸 row 의 base 가 canonical 매핑으로 보존된다.
    assert areas_store._repo_base(pm_paths.home_at(board.REPO), "service-c") == "develop"
    # 기존 구 row(base 셀 없음)는 여전히 None 으로 대체(회귀 0).
    assert areas_store._repo_base(pm_paths.home_at(board.REPO), "service-a") is None


def test_areas_append_base_to_3col_multiclone_header_preserves_base(board):
    """3칸 멀티-clone 헤더(`prefix|area|owner`) + areas_append(base=) → base 보존 (codex T-0075 round2).

    3칸 구 스키마는 canonical prefix 가 *아니다*(`prefix` 가 1번째) — 헤더를 넘는 셀을 canonical
    순서로 이어 매핑하면 garbling 된다. 신 row 는 항상 완전 6칸 canonical 이므로 *셀 수 == canonical
    폭* 이면 헤더 무관 canonical 매핑 → `repo`/`base` 정확. 기존 3칸 row 는 자기 헤더로(무회귀).
    """
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_OLD_SCHEMA, encoding="utf-8")   # 3칸 prefix|area|owner
    areas_registry.areas_append(pm_paths.home_at(board.REPO), "ORD", "", "carol",
                       repo="service-c", git="git@x:c.git", test_cmd="pytest -q",
                       base="develop")
    assert areas_store._repo_base(pm_paths.home_at(board.REPO), "service-c") == "develop"            # 6칸 row → canonical, base 정확
    # 기존 3칸 멀티-clone row(PAY/ACC)는 자기 헤더로 그대로 수집(회귀 0).
    assert set(areas_store.registered_prefixes(pm_paths.home_at(board.REPO))) >= {"PAY", "ACC", "ORD"}


def test_parse_areas_6col_base_row_under_5col_header_preserves_base(board):
    """직전 버전(T-0075)이 5칸 헤더 아래 append 한 *6칸* base row 가 보존된다 (codex T-0076 회귀).

    T-0076 이 `_AREAS_COLUMNS` 를 7칸으로 키운 뒤 `len(cells)==canonical폭` 만 보면, T-0075 엔진이
    이미 써둔 6칸 canonical row 가 다시 헤더(5칸) 매핑으로 떨어져 `base` 가 유실된다 → `len(cells) >
    len(header)`(헤더보다 넓은 = 신 스키마 row)로 매핑해 6칸·7칸 신 row 둘 다 canonical 보존.
    """
    # 5칸 per-repo 헤더(base/protected 칼럼 없음) + T-0075 가 append 한 6칸 base row.
    areas = (
        "# Area Registry\n\n"
        "| repo | prefix | git | test_cmd | owner |\n"
        "|---|---|---|---|---|\n"
        "| service-a | PAY | git@x:a.git | pytest -q | alice |\n"           # 구 5칸 row
        "| service-c | ORD | git@x:c.git | pytest -q | carol | develop |\n"  # T-0075 6칸 base row
    )
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(areas, encoding="utf-8")
    assert areas_store._repo_base(pm_paths.home_at(board.REPO), "service-c") == "develop"   # 6칸 row(>5칸 헤더) → canonical, base 보존
    assert areas_store._repo_base(pm_paths.home_at(board.REPO), "service-a") is None         # 구 5칸 row → base 없음(회귀 0)


def test_repo_base_empty_base_is_none(board):
    """빈 base 칼럼(부분 등록) → None (worktree add 가 현행 bare HEAD 동작·T-0075)."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_BASE_SCHEMA, encoding="utf-8")
    assert areas_store._repo_base(pm_paths.home_at(board.REPO), "service-b") is None   # base 칼럼 빈 값


def test_repo_base_old_schema_is_none(board):
    """base 칼럼 없는 구 레지스트리 → None (하위호환·worktree 현행 동작·T-0075)."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_NEW_SCHEMA, encoding="utf-8")  # base 칼럼 없음
    assert areas_store._repo_base(pm_paths.home_at(board.REPO), "service-a") is None


def test_repo_base_absent_repo_is_none(board):
    """미등록 repo → None (T-0075)."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_BASE_SCHEMA, encoding="utf-8")
    assert areas_store._repo_base(pm_paths.home_at(board.REPO), "nope") is None


def test_repo_base_no_registry_is_none(board):
    """areas.md 부재(솔로) → None (T-0075)."""
    assert areas_store._repo_base(pm_paths.home_at(board.REPO), "service-a") is None


# ════════════════════════════════════════════════════════════════════════
# areas.md git 칼럼 URL 조회 (_areas_git_url · T-0291) — multi-user hydrate clone 원 URL
# `--git` 미제공 시 cmd_repo_add 가 이 값으로 2번째 사용자의 bare mirror 를 hydrate 한다.
# ════════════════════════════════════════════════════════════════════════

def test_areas_git_url_resolves_from_areas(board):
    """_areas_git_url(repo) → areas.md 그 repo 의 git 칼럼 URL (T-0291·hydrate clone 원)."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_NEW_SCHEMA, encoding="utf-8")
    assert areas_store._areas_git_url(pm_paths.home_at(board.REPO), "service-a") == "git@github.com:me/a.git"
    assert areas_store._areas_git_url(pm_paths.home_at(board.REPO), "service-b") == "git@github.com:me/b.git"


def test_areas_git_url_absent_repo_is_none(board):
    """미등록 repo → None (호출자 cmd_repo_add fail-loud·T-0291)."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_NEW_SCHEMA, encoding="utf-8")
    assert areas_store._areas_git_url(pm_paths.home_at(board.REPO), "nope") is None


def test_areas_git_url_no_registry_is_none(board):
    """areas.md 부재(솔로) → None (T-0291)."""
    assert areas_store._areas_git_url(pm_paths.home_at(board.REPO), "service-a") is None


def test_areas_git_url_empty_column_is_none(board):
    """git 칼럼 빈 값(부분 등록) → None (`--git` 명시 요구로 전환·T-0291)."""
    areas = (
        "# Area Registry\n\n"
        "| repo | prefix | git | test_cmd | owner |\n"
        "|---|---|---|---|---|\n"
        "| service-a | PAY |  | pytest -q | alice |\n"
    )
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(areas, encoding="utf-8")
    assert areas_store._areas_git_url(pm_paths.home_at(board.REPO), "service-a") is None


def test_areas_git_url_duplicate_rows_first_match(board):
    """중복 행이면 first-match (결정론적·_repo_base·_areas_row_for_prefix 와 같은 방식·T-0291).

    같은 repo=같은 URL 이라 실무상 결정론적이지만, 방어적으로 *첫 행* URL 을 반환함을 못박는다.
    """
    areas = (
        "# Area Registry\n\n"
        "| repo | prefix | git | test_cmd | owner |\n"
        "|---|---|---|---|---|\n"
        "| service-a | PAY | git@h:first/a.git | pytest -q | alice |\n"
        "| service-a | PAY | git@h:second/a.git | pytest -q | alice |\n"
    )
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(areas, encoding="utf-8")
    assert areas_store._areas_git_url(pm_paths.home_at(board.REPO), "service-a") == "git@h:first/a.git"


# ════════════════════════════════════════════════════════════════════════
# areas.md protected 칼럼 (T-0076) — 파싱·default 로 대체·하위호환·areas_append·_repo_protected
# ════════════════════════════════════════════════════════════════════════

def test_parse_areas_protected_schema_maps_protected_column(board):
    """신 스키마 파싱 — protected 칼럼을 헤더로 매핑한다 (T-0076)."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_PROTECTED_SCHEMA, encoding="utf-8")
    header, rows = areas_store._parse_areas(pm_paths.home_at(board.REPO))
    assert header == ["repo", "prefix", "git", "test_cmd", "owner", "base", "protected"]
    assert rows[0]["protected"] == "main,develop"   # 명시 protected(쉼표분리)
    assert rows[1]["protected"] == ""               # 빈 protected → default 로 대체


def test_default_protected_constant(board):
    """엔진 default 상수 = (main, master, develop) (T-0076)."""
    assert areas_rules.DEFAULT_PROTECTED == ("main", "master", "develop")


def test_repo_protected_resolves_explicit_list(board):
    """_repo_protected(repo) → areas.md 그 repo 의 protected 칼럼(쉼표분리·strip) (T-0076)."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_PROTECTED_SCHEMA, encoding="utf-8")
    assert areas_store._repo_protected(pm_paths.home_at(board.REPO), "service-a") == ["main", "develop"]


def test_repo_protected_empty_column_falls_back_to_default(board):
    """빈 protected 칼럼(부분 등록) → DEFAULT_PROTECTED 로 대체 (T-0076·_repo_base 와 다름)."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_PROTECTED_SCHEMA, encoding="utf-8")
    assert areas_store._repo_protected(pm_paths.home_at(board.REPO), "service-b") == ["main", "master", "develop"]


def test_repo_protected_old_schema_falls_back_to_default(board):
    """protected 칼럼 없는 구 레지스트리(base/per-repo) → DEFAULT_PROTECTED 로 대체 (하위호환·T-0076)."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_BASE_SCHEMA, encoding="utf-8")  # protected 칼럼 없음
    assert areas_store._repo_protected(pm_paths.home_at(board.REPO), "service-a") == ["main", "master", "develop"]


def test_repo_protected_absent_repo_falls_back_to_default(board):
    """미등록 repo → DEFAULT_PROTECTED 로 대체 (안전 기본값·T-0076)."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_PROTECTED_SCHEMA, encoding="utf-8")
    assert areas_store._repo_protected(pm_paths.home_at(board.REPO), "nope") == ["main", "master", "develop"]


def test_repo_protected_no_registry_falls_back_to_default(board):
    """areas.md 부재(솔로) → DEFAULT_PROTECTED 로 대체 (T-0076)."""
    assert areas_store._repo_protected(pm_paths.home_at(board.REPO), "service-a") == ["main", "master", "develop"]


def test_repo_protected_strips_and_drops_empty_tokens(board):
    """쉼표분리 토큰 strip + 빈 토큰 제거 — `main, , develop,` → [main, develop] (T-0076)."""
    schema = (
        "# Area Registry\n\n"
        "| repo | prefix | git | test_cmd | owner | base | protected |\n"
        "|---|---|---|---|---|---|---|\n"
        "| service-a | PAY | g | pytest -q | alice | develop | main, , develop, |\n"
    )
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(schema, encoding="utf-8")
    assert areas_store._repo_protected(pm_paths.home_at(board.REPO), "service-a") == ["main", "develop"]


def test_areas_append_writes_protected_column(board):
    """areas_append(protected=) → protected 칼럼에 기록 + 신 7칸 스키마 헤더 생성 (T-0076)."""
    areas_registry.areas_append(pm_paths.home_at(board.REPO), "PAY", "", "alice",
                       repo="service-a", git="git@x:a.git", test_cmd="pytest -q",
                       base="develop", protected="main,develop")
    text = pm_paths.areas_file(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8")
    assert "| repo | prefix | git | test_cmd | owner | base | protected |" in text
    assert ("| service-a | PAY | git@x:a.git | pytest -q | alice | develop "
            "| main,develop |") in text
    assert areas_store._repo_protected(pm_paths.home_at(board.REPO), "service-a") == ["main", "develop"]


def test_areas_append_protected_default_empty_falls_back(board):
    """areas_append(protected 미지정) → 빈 칼럼 + _repo_protected DEFAULT 로 대체 (T-0076)."""
    areas_registry.areas_append(pm_paths.home_at(board.REPO), "PAY", "", "alice", repo="service-a", test_cmd="pytest -q")
    row = areas_store._areas_row_for_prefix(pm_paths.home_at(board.REPO), "PAY")
    assert row["protected"] == ""                # protected 미지정 → 빈 칼럼
    assert areas_store._repo_protected(pm_paths.home_at(board.REPO), "service-a") == ["main", "master", "develop"]


def test_areas_append_protected_to_base_header_preserves_protected(board):
    """업그레이드(구 6칸 base 헤더) + areas_append(protected=) → protected 보존 (canonical 폭 가드·T-0076).

    T-0075 base 헤더(6칸·protected 없음)에 7칸 row 가 append 되면, 헤더 길이만큼만 매핑 시
    7번째(protected) 셀이 유실된다 → `_parse_areas` 가 셀 수 == canonical 폭(7)이면 헤더 무관
    canonical 매핑(codex T-0075 검사의 7칸 확장).
    """
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_BASE_SCHEMA, encoding="utf-8")  # 구 6칸 base 헤더(protected 없음)
    areas_registry.areas_append(pm_paths.home_at(board.REPO), "ORD", "", "carol",
                       repo="service-c", git="git@x:c.git", test_cmd="pytest -q",
                       base="develop", protected="main")
    # 헤더는 6칸 그대로지만 append 된 7칸 row 의 protected 가 canonical 매핑으로 보존된다.
    assert areas_store._repo_protected(pm_paths.home_at(board.REPO), "service-c") == ["main"]
    # 기존 구 base row(protected 셀 없음)는 여전히 DEFAULT 로 대체(회귀 0).
    assert areas_store._repo_protected(pm_paths.home_at(board.REPO), "service-a") == ["main", "master", "develop"]


# ════════════════════════════════════════════════════════════════════════
# areas.md area_owner 칼럼 (T-0161·ADR-0033 ③) — 파싱·하위호환·areas_append·읽기
# ════════════════════════════════════════════════════════════════════════

def test_parse_areas_area_owner_schema_maps_column(board):
    """신 8칸 스키마 파싱 — area_owner 칼럼을 헤더로 매핑한다 (T-0161)."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_AREA_OWNER_SCHEMA, encoding="utf-8")
    header, rows = areas_store._parse_areas(pm_paths.home_at(board.REPO))
    assert header == ["repo", "prefix", "git", "test_cmd", "owner", "base",
                      "protected", "area_owner"]
    assert rows[0]["area_owner"] == "alice"   # 명시 area_owner(단일 user 토큰)
    assert rows[1]["area_owner"] == ""        # 빈 area_owner → 읽으면 None


def test_areas_columns_canonical_includes_area_owner(board):
    """canonical 칼럼 순서 — area_owner(T-0161) 뒤 끝에 verify(저장소 층 검증 값·T-1069)."""
    assert areas_rules._AREAS_COLUMNS == (
        "repo", "prefix", "git", "test_cmd", "owner", "base", "protected",
        "area_owner", "verify")


def test_areas_append_new_file_writes_nine_columns_with_empty_verify(board):
    """새 파일 등록은 9열 머리와 9칸 행을 쓰고 `verify` 칸은 비운다(검증 값은 `pm-config verify` 만)."""
    home = pm_paths.home_at(board.REPO)
    areas_registry.areas_append(home, "", "", "me", repo="svc", git="git@h:me/svc.git",
                                base="main")
    lines = [ln for ln in pm_paths.areas_file(home).read_text(encoding="utf-8").splitlines()
             if ln.startswith("|")]
    assert lines[0] == ("| repo | prefix | git | test_cmd | owner | base | protected | "
                        "area_owner | verify |")
    assert lines[1] == "|---|---|---|---|---|---|---|---|---|"
    assert len(areas_rules._split_areas_row(lines[2])) == 9
    _header, rows = areas_store._parse_areas(home)
    assert rows[0]["repo"] == "svc" and rows[0]["verify"] == ""


def test_nine_cell_row_under_an_eight_column_header_keeps_both_names(board):
    """8열 머리 파일에 붙인 9칸 행은 canonical 순서로 읽힌다 — `verify` 빈 값, `test_cmd` 는 그 값."""
    home = pm_paths.home_at(board.REPO)
    pm_paths.areas_file(home).write_text(
        "| repo | prefix | git | test_cmd | owner | base | protected | area_owner |\n"
        "|---|---|---|---|---|---|---|---|\n"
        "| old |  | git@h:me/old.git | make old | me | main |  | me |\n", encoding="utf-8")
    areas_registry.areas_append(home, "", "", "me", repo="svc", git="git@h:me/svc.git",
                                test_cmd="make svc", base="main")
    _header, rows = areas_store._parse_areas(home)
    by_repo = {row["repo"]: row for row in rows}
    assert by_repo["svc"]["verify"] == "" and by_repo["svc"]["test_cmd"] == "make svc"
    assert "verify" not in by_repo["old"] and by_repo["old"]["test_cmd"] == "make old"
    assert areas_store._repo_verify(home, "svc") is None
    assert areas_store._repo_verify(home, "old") is None


def test_repo_area_owner_resolves_from_areas(board):
    """areas.md 그 repo 행의 area_owner 를 읽는다 (T-0161)."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_AREA_OWNER_SCHEMA, encoding="utf-8")
    assert _area_owner(board, "service-a") == "alice"


def test_repo_area_owner_empty_column_is_none(board):
    """빈 area_owner 칼럼(부분 등록) → None (`--mine` 풀이 비소유 처리·T-0161)."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_AREA_OWNER_SCHEMA, encoding="utf-8")
    assert _area_owner(board, "service-b") is None


def test_repo_area_owner_old_schema_is_none(board):
    """area_owner 칼럼 없는 구 레지스트리(protected/base/per-repo) → None (하위호환·T-0161).

    ADR-0014 의 기존 owner 칼럼은 그대로 두고(overload 금지), area_owner 칼럼만 없으므로
    구 areas.md(7칸 protected·6칸 base·5칸 per-repo)는 무변경 동작 — area_owner None 으로 대체.
    """
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_PROTECTED_SCHEMA, encoding="utf-8")  # 7칸·area_owner 없음
    assert _area_owner(board, "service-a") is None
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_BASE_SCHEMA, encoding="utf-8")       # 6칸·area_owner 없음
    assert _area_owner(board, "service-a") is None
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_NEW_SCHEMA, encoding="utf-8")        # 5칸·area_owner 없음
    assert _area_owner(board, "service-a") is None


def test_repo_area_owner_does_not_overload_owner(board):
    """area_owner 는 ADR-0014 owner 와 별개 — owner(registrant)≠area_owner(user) (T-0161)."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_AREA_OWNER_SCHEMA, encoding="utf-8")
    row = areas_store._areas_row_for_prefix(pm_paths.home_at(board.REPO), "PAY")
    assert row["owner"] == "alice"        # registrant(ADR-0014)
    assert row["area_owner"] == "alice"   # user 소유(별도 칼럼) — 값은 같아도 *다른 칼럼*
    # service-b: owner=bob 인데 area_owner 는 빈 값(두 칼럼이 독립임을 확증).
    row_b = areas_store._areas_row_for_prefix(pm_paths.home_at(board.REPO), "ACC")
    assert row_b["owner"] == "bob"
    assert row_b["area_owner"] == ""


def test_repo_area_owner_absent_repo_is_none(board):
    """미등록 repo → None (T-0161)."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_AREA_OWNER_SCHEMA, encoding="utf-8")
    assert _area_owner(board, "nope") is None


def test_repo_area_owner_no_registry_is_none(board):
    """areas.md 부재(솔로) → None (T-0161)."""
    assert _area_owner(board, "service-a") is None


def test_areas_append_writes_area_owner_column(board):
    """areas_append(area_owner=) → area_owner 칼럼 기록 + 신 8칸 스키마 헤더 생성 (T-0161)."""
    areas_registry.areas_append(pm_paths.home_at(board.REPO), "PAY", "", "alice",
                       repo="service-a", git="git@x:a.git", test_cmd="pytest -q",
                       base="develop", protected="main", area_owner="alice")
    text = pm_paths.areas_file(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8")
    assert ("| repo | prefix | git | test_cmd | owner | base | protected "
            "| area_owner |") in text
    assert ("| service-a | PAY | git@x:a.git | pytest -q | alice | develop "
            "| main | alice |") in text
    assert _area_owner(board, "service-a") == "alice"


def test_areas_append_area_owner_default_empty(board):
    """areas_append(area_owner 미지정) → 빈 칼럼 + 읽으면 None (T-0161)."""
    areas_registry.areas_append(pm_paths.home_at(board.REPO), "PAY", "", "alice", repo="service-a", test_cmd="pytest -q")
    row = areas_store._areas_row_for_prefix(pm_paths.home_at(board.REPO), "PAY")
    assert row["area_owner"] == ""                       # 미지정 → 빈 칼럼
    assert _area_owner(board, "service-a") is None    # 빈 값 → None 으로 대체


def test_areas_append_area_owner_to_protected_header_preserves(board):
    """업그레이드(구 7칸 protected 헤더) + areas_append(area_owner=) → area_owner 보존 (canonical 8칸 가드·T-0161).

    T-0076 protected 헤더(7칸·area_owner 없음)에 8칸 row 가 append 되면, 헤더 길이만큼만 매핑 시
    8번째(area_owner) 셀이 유실된다 → `_parse_areas` 가 셀 수 > 헤더(7칸 → 8칸 신 row)이면 헤더
    무관 canonical 매핑(codex T-0075 검사의 8칸 확장).
    """
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_PROTECTED_SCHEMA, encoding="utf-8")  # 구 7칸 protected 헤더(area_owner 없음)
    areas_registry.areas_append(pm_paths.home_at(board.REPO), "ORD", "", "carol",
                       repo="service-c", git="git@x:c.git", test_cmd="pytest -q",
                       base="develop", protected="main", area_owner="carol")
    # 헤더는 7칸 그대로지만 append 된 8칸 row 의 area_owner 가 canonical 매핑으로 보존된다.
    assert _area_owner(board, "service-c") == "carol"
    # 기존 구 protected row(area_owner 셀 없음)는 여전히 None 으로 대체(회귀 0).
    assert _area_owner(board, "service-a") is None


# ════════════════════════════════════════════════════════════════════════
# _test_cmd — per-repo 해소 + 솔로로 대체
# ════════════════════════════════════════════════════════════════════════

def test_test_cmd_override_wins(board):
    """--cmd override 가 최우선 — areas/local.conf 무시."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_NEW_SCHEMA, encoding="utf-8")
    pm_paths.home_at(board.REPO).local_conf.write_text("prefix=PAY\n", encoding="utf-8")
    assert regression._test_cmd(pm_paths.home_at(board.REPO), "custom -x") == "custom -x"


def test_test_cmd_solo_no_registry_falls_back_to_local_conf(board):
    """솔로(areas.md 부재) → local.conf test_cmd 로 대체 (100% 하위호환)."""
    assert not pm_paths.areas_file(pm_paths.home_at(board.REPO)).exists()
    pm_paths.home_at(board.REPO).local_conf.write_text("test.cmd=pytest -q --strict\n", encoding="utf-8")
    assert regression._test_cmd(pm_paths.home_at(board.REPO), None) == "pytest -q --strict"


def test_test_cmd_solo_no_local_conf_defaults_to_parallel_pytest_when_xdist_available(
    board, monkeypatch,
):
    """솔로 + local.conf 부재 + xdist 가용 → 병렬 전체 회귀가 기계 기본."""
    monkeypatch.setattr(python_env, "_pytest_xdist_available", lambda _py: True)
    assert regression._test_cmd(pm_paths.home_at(board.REPO), None) == (
        f"{board.sys.executable} -m pytest tests/ -q -n auto"
    )


def test_default_pytest_cmd_keeps_serial_only_when_xdist_is_unavailable(board, monkeypatch):
    monkeypatch.setattr(python_env, "_pytest_xdist_available", lambda _py: False)
    assert python_env.default_pytest_cmd("python") == "python -m pytest tests/ -q"


def test_test_cmd_no_prefix_in_multi_mode_falls_back(board):
    """areas.md 존재하나 활성 prefix 미해소(local.conf prefix 없음) → 솔로로 대체."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_NEW_SCHEMA, encoding="utf-8")
    pm_paths.home_at(board.REPO).local_conf.write_text("test.cmd=fallback-cmd\n", encoding="utf-8")  # prefix 없음
    assert regression._test_cmd(pm_paths.home_at(board.REPO), None) == "fallback-cmd"


def test_test_cmd_empty_areas_test_cmd_falls_back(board):
    """활성 repo 행은 있으나 test_cmd 칼럼이 빈 값 → 솔로로 대체 (부분 등록 하위호환).

    구 스키마(test_cmd 칼럼 없음)·`areas_append` 부분 등록(빈 test_cmd) 모두 이 경로.
    """
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_OLD_SCHEMA, encoding="utf-8")  # test_cmd 칼럼 없음
    pm_paths.home_at(board.REPO).local_conf.write_text("prefix=PAY\ntest.cmd=legacy-cmd\n", encoding="utf-8")
    assert regression._test_cmd(pm_paths.home_at(board.REPO), None) == "legacy-cmd"


# ════════════════════════════════════════════════════════════════════════
# _active_slot_test_cmd / _test_cmd 슬롯 레이어 (T-0066 · ADR-0014 amend)
# board 는 worktree_pool 을 import 하지 않고 슬롯 대여 기록 *파일* 을 직접 read.
# ════════════════════════════════════════════════════════════════════════

def _write_records(board, *leases):
    """슬롯 대여 기록 파일(LEASES_FILE)에 엔트리를 직접 쓴다 (worktree_pool atomic write 와 같은 스키마).

    board 는 worktree_pool 을 import 하지 않으므로 테스트도 import 없이 파일 스키마로만 친다 —
    `{"leases": [...]}`. 각 엔트리 dict 는 worktree_pool.Lease.to_dict() 와 같은 구조.
    """
    import json
    pm_paths.leases_file(pm_paths.home_at(board.REPO)).parent.mkdir(parents=True, exist_ok=True)
    pm_paths.leases_file(pm_paths.home_at(board.REPO)).write_text(json.dumps({"leases": list(leases)}), encoding="utf-8")


def _lease_row(*, slot, repo, session, state="leased", test_cmd=None):
    return {"slot": slot, "repo": repo, "branch": None, "session": session,
            "started": "t", "state": state, "test_cmd": test_cmd}


def test_active_slot_test_cmd_matches_session_leased(board, monkeypatch):
    """활성 슬롯(session 매칭·state=leased)의 test_cmd 를 돌려준다."""
    monkeypatch.setattr(lease_store, "session_name", lambda _home, override=None: "me")
    _write_records(board, _lease_row(slot="work/A_1", repo="A", session="me",
                                    test_cmd="ctest -R hil1"))
    assert regression._active_slot_test_cmd(pm_paths.home_at(board.REPO)) == "ctest -R hil1"


def test_active_slot_test_cmd_absent_records_returns_none(board):
    """슬롯 대여 기록 부재 → None (솔로/multi-PM-미연결 무영향·다음 레이어로 대체)."""
    assert not pm_paths.leases_file(pm_paths.home_at(board.REPO)).exists()
    assert regression._active_slot_test_cmd(pm_paths.home_at(board.REPO)) is None


def test_active_slot_test_cmd_parse_failure_returns_none(board, monkeypatch):
    """기록 파싱 실패(손상 JSON) → None (fail-soft·에러로 죽지 않음)."""
    pm_paths.leases_file(pm_paths.home_at(board.REPO)).parent.mkdir(parents=True, exist_ok=True)
    pm_paths.leases_file(pm_paths.home_at(board.REPO)).write_text("{ not json", encoding="utf-8")
    assert regression._active_slot_test_cmd(pm_paths.home_at(board.REPO)) is None


def test_test_cmd_slot_layer_wins_over_areas(board, monkeypatch):
    """활성 슬롯 test_cmd 가 repo areas 보다 우선 — per-slot 레이어가 per-repo 위.

    PAY 활성(areas → pytest -q)이라도, 이 세션의 leased 슬롯 test_cmd 가 나와야 한다.
    무력화(슬롯 레이어 제거) 시 areas 의 pytest -q 가 나와 이 단언 FAIL.
    """
    monkeypatch.setattr(lease_store, "session_name", lambda _home, override=None: "me")
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_NEW_SCHEMA, encoding="utf-8")
    pm_paths.home_at(board.REPO).local_conf.write_text("prefix=PAY\n", encoding="utf-8")  # areas → pytest -q
    _write_records(board, _lease_row(slot="work/A_1", repo="A", session="me",
                                    test_cmd="make hil2"))
    assert regression._test_cmd(pm_paths.home_at(board.REPO), None) == "make hil2"


def test_test_cmd_slot_layer_session_mismatch_ignored(board, monkeypatch):
    """다른 session 의 슬롯은 무시 — areas per-repo(등록 prefix 1개) 로 대체 (session 매칭 정확성).

    기록에 leased 슬롯이 있어도 그게 *다른* 세션이면 이 세션의 회귀명령이 아니다.
    등록 repo 가 service-a 하나(→ PAY areas → pytest -q)이고 슬롯의 make hil2 는 무시된다.
    """
    monkeypatch.setattr(lease_store, "session_name", lambda _home, override=None: "me")
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_SERVICE_A_ONLY, encoding="utf-8")
    _write_records(board, _lease_row(slot="work/A_1", repo="A", session="other",
                                    test_cmd="make hil2"))  # 다른 세션
    assert regression._test_cmd(pm_paths.home_at(board.REPO), None) == "pytest -q"  # areas 로 대체(슬롯 무시)


def test_test_cmd_slot_layer_non_leased_ignored(board, monkeypatch):
    """idle 슬롯(state!=leased)은 무시 — areas per-repo(등록 prefix 1개) 로 대체."""
    monkeypatch.setattr(lease_store, "session_name", lambda _home, override=None: "me")
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_SERVICE_A_ONLY, encoding="utf-8")
    _write_records(board, _lease_row(slot="work/service-a_1", repo="service-a",
                                    session="me", state="idle",
                                    test_cmd="make hil2"))
    assert regression._test_cmd(pm_paths.home_at(board.REPO), None) == "pytest -q"  # idle 슬롯 무시 → areas(service-a/PAY)


def test_test_cmd_slot_layer_empty_test_cmd_falls_back_to_areas(board, monkeypatch):
    """활성 슬롯은 매칭되나 test_cmd 가 빈/None → areas per-repo(등록 prefix 1개) 로 대체 (바인딩 없는 슬롯)."""
    monkeypatch.setattr(lease_store, "session_name", lambda _home, override=None: "me")
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_SERVICE_A_ONLY, encoding="utf-8")
    _write_records(board, _lease_row(slot="work/service-a_1", repo="service-a",
                                    session="me", test_cmd=None))  # 바인딩 없음
    assert regression._test_cmd(pm_paths.home_at(board.REPO), None) == "pytest -q"  # areas 로 대체(service-a/PAY)


def test_test_cmd_slot_layer_absent_records_falls_back_to_areas(board, monkeypatch):
    """기록 부재 → 슬롯 레이어 skip, 등록 prefix 1개로 areas per-repo 대체 (per-repo 정상 동작)."""
    monkeypatch.setattr(lease_store, "session_name", lambda _home, override=None: "me")
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_SERVICE_B_ONLY, encoding="utf-8")  # service-b/ACC → go test ./...
    assert not pm_paths.leases_file(pm_paths.home_at(board.REPO)).exists()
    assert regression._test_cmd(pm_paths.home_at(board.REPO), None) == "go test ./..."


def test_test_cmd_override_wins_over_slot(board, monkeypatch):
    """--cmd override 가 슬롯 레이어보다 우선 (최상위 우선순위 보존)."""
    monkeypatch.setattr(lease_store, "session_name", lambda _home, override=None: "me")
    _write_records(board, _lease_row(slot="work/A_1", repo="A", session="me",
                                    test_cmd="make hil2"))
    assert regression._test_cmd(pm_paths.home_at(board.REPO), "custom -x") == "custom -x"


def test_test_cmd_solo_no_records_unaffected(board):
    """솔로(기록 없음·areas 없음) → local.conf 로 대체 — 슬롯 레이어 추가가 솔로 무영향."""
    assert not pm_paths.leases_file(pm_paths.home_at(board.REPO)).exists()
    pm_paths.home_at(board.REPO).local_conf.write_text("test.cmd=pytest -q --strict\n", encoding="utf-8")
    assert regression._test_cmd(pm_paths.home_at(board.REPO), None) == "pytest -q --strict"


def test_test_cmd_slot_layer_distinct_slots_same_repo(board, monkeypatch):
    """같은 repo 의 두 슬롯이 서로 다른 test_cmd — 세션 매칭으로 *이* 세션 슬롯만 해소.

    실 동기(T-0066): 한 integration repo, 슬롯별 다른 HIL 빌드 타깃. 세션 me 가 work/A_2 를
    leased 했으면 A_2 의 test_cmd 가 나와야 한다(A_1 의 다른 세션 명령 아님).
    """
    monkeypatch.setattr(lease_store, "session_name", lambda _home, override=None: "me")
    _write_records(
        board,
        _lease_row(slot="work/A_1", repo="A", session="peer", test_cmd="make hil1"),
        _lease_row(slot="work/A_2", repo="A", session="me", test_cmd="make hil2"),
    )
    assert regression._test_cmd(pm_paths.home_at(board.REPO), None) == "make hil2"


# ════════════════════════════════════════════════════════════════════════
# session_name 해소 층 + default-session END-TO-END (T-0066 must-fix · T-0779 amend)
# 핵심 회귀 핀: 저장측(worktree_pool._default_session)과 매칭측(lease_store.session_name)이
# *같은 구조* 여야 per-slot test_cmd 가 매칭된다. 두 모듈이 공유하는 층은 env 명시와 단일-lease
# 유도뿐이다 — per-clone local.conf `session=` 층은 폐지됐다(T-0779).
# ════════════════════════════════════════════════════════════════════════

def test_session_name_ignores_local_conf(board, monkeypatch):
    """lease_store.session_name: env·lease 없음 + conf `session=foo` → None (대체 폐지·T-0779)."""
    monkeypatch.delenv("PM_SESSION_NAME", raising=False)
    monkeypatch.delenv("CLAUDE_SESSION_NAME", raising=False)
    pm_paths.home_at(board.REPO).local_conf.write_text("session=foo\n", encoding="utf-8")
    assert lease_store.session_name(pm_paths.home_at(board.REPO)) is None


def test_session_name_env_is_the_explicit_layer(board, monkeypatch):
    """env 명시가 해소 1층 — conf 에 다른 값이 남아 있어도 무관하다."""
    monkeypatch.setenv("CLAUDE_SESSION_NAME", "from-env")
    pm_paths.home_at(board.REPO).local_conf.write_text("session=foo\n", encoding="utf-8")
    assert lease_store.session_name(pm_paths.home_at(board.REPO)) == "from-env"


def _load_wp_for_board(board):
    """board 와 *같은 tmp 기록/local.conf* 를 공유하도록 worktree_pool 을 바인딩한다.

    board fixture 가 연결한 LEASES_FILE/LOCAL_CONF/REPO 를 그대로 worktree_pool 전역에
    꽂아, create_slot(저장측)이 쓴 기록을 regression._active_slot_test_cmd(매칭측)가 읽게 한다 —
    end-to-end 로 두 모듈의 세션 해소 일치를 친다. board 는 worktree_pool 을 import 하지
    않으므로(ADR-0013) 테스트가 파일 경로로만 둘을 잇는다.
    """
    spec = importlib.util.spec_from_file_location("wp_e2e", TOOLS / "worktree_pool.py")
    wp = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(wp)
    proj = board._tmp
    local = proj / ".project_manager" / ".local"
    wp.REPO = proj
    wp.LEASES_FILE = pm_paths.leases_file(pm_paths.home_at(board.REPO))              # 같은 기록 파일 공유
    wp.LEASES_LOCK = local / "worktree-leases.lock"
    wp.WORK_DIR = proj / "work"
    wp.REPOS_DIR = proj / ".repos"
    return wp


def test_default_session_e2e_env_binding_match(board, monkeypatch):
    """END-TO-END must-fix 핀 — env 바인딩(`PM_SESSION_NAME=foo`):

    worktree_pool.create_slot + alloc(owner_task=foo) → lease.session=foo 로 저장 →
    regression._active_slot_test_cmd()(session_name→foo 매칭) 가 그 슬롯 test_cmd 반환.
    두 모듈의 해소 층이 어긋나면(한쪽만 다른 값으로 해소) 매칭이 깨져 None 이 된다.
    """
    monkeypatch.delenv("CLAUDE_SESSION_NAME", raising=False)
    monkeypatch.setenv("PM_SESSION_NAME", "foo")
    pm_paths.home_at(board.REPO).local_conf.write_text("session=ignored\n", encoding="utf-8")  # 읽는 층 없음
    wp = _load_wp_for_board(board)
    (board._tmp / ".repos").mkdir(parents=True, exist_ok=True)
    pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A").mkdir(parents=True, exist_ok=True)  # bare 부재 가드 통과
    # 대여는 task pm_state 를 만든다 — 그 원천(공용 template)을 tmp 트리에 실물로 둔다.
    template = pm_paths._task_pm_state_template_file(pm_paths.home_at(wp.REPO))
    template.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(REPO / ".project_manager" / "wiki" / "pm_state.template.md", template)

    class _FakeGit:
        def __call__(self, argv):
            # bare 실검증 가드(T-0294·2조건) — is-bare "true" + HEAD rc0 둘 다로 유효 bare 모델.
            if "rev-parse" in argv and "--is-bare-repository" in argv:
                return (0, "true\n")
            if "rev-parse" in argv and "--verify" in argv and argv[-1] == "HEAD":
                return (0, "0123abc\n")
            # 슬롯 브랜치를 판 커밋(부모 기록의 갈라진 커밋) — `rev-parse --verify <ref>^{commit}`.
            if argv[:2] == ["rev-parse", "--verify"] and argv[-1].endswith("^{commit}"):
                return (0, "0123abc\n")
            return (0, "")

    git = _FakeGit()
    worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", git_runner=git, test_cmd="make hil2")  # 생성 = 무소유 idle pool 슬롯
    # 생성은 풀 확장이고 점유는 대여다(T-0915) — 대여가 그 슬롯을 task foo 명의로 만든다
    # (대여는 owner_task 필수·세션 명의 대여 없음 — T-0962).
    worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", owner_task="foo", git_runner=git)
    # 매칭측: lease_store.session_name() 도 env → foo 로 해소돼야 슬롯이 매칭된다.
    assert lease_store.session_name(pm_paths.home_at(board.REPO)) == "foo"
    assert regression._active_slot_test_cmd(pm_paths.home_at(board.REPO)) == "make hil2"
    assert regression._test_cmd(pm_paths.home_at(board.REPO), None) == "make hil2"


def test_default_session_e2e_single_lease_derives_over_stale_conf(board, monkeypatch):
    """ADR-0040 D1 — 단일-lease 유도가 stale local.conf 와 어긋나도 매칭측/저장측이 일치.

    기록에 leased 슬롯이 정확히 1개(session=host_pid)면 lease_store.session_name 은 그 lease 에서
    유도하므로(stale local.conf session=foo 는 건너뜀·유도값 승), `_active_slot_test_cmd` 의
    session 매칭이 성립해 슬롯 test_cmd 를 돌려준다. T-0066 이 local.conf 레이어 통일로
    패치하던 비대칭은 count-based 유도로 원천 해소됐고, 그 층 자체는 T-0779 가 지웠다.
    """
    import os
    import socket
    monkeypatch.delenv("PM_SESSION_NAME", raising=False)
    monkeypatch.delenv("CLAUDE_SESSION_NAME", raising=False)
    host_pid = f"{socket.gethostname()}-{os.getpid()}"
    _write_records(board, _lease_row(slot="work/A_1", repo="A",
                                    session=host_pid, test_cmd="make hil2"))
    pm_paths.home_at(board.REPO).local_conf.write_text("session=foo\n", encoding="utf-8")  # 잔존 구키 — 읽는 층 없음
    assert lease_store.session_name(pm_paths.home_at(board.REPO)) == host_pid              # 단일-lease 유도(local.conf foo 아님)
    assert regression._active_slot_test_cmd(pm_paths.home_at(board.REPO)) == "make hil2"  # 매칭 성립 → 슬롯 test_cmd


# ════════════════════════════════════════════════════════════════════════
# _active_slot_test_cmd fail-soft 가드 — 비-dict/비-list JSON (should-fix·isinstance)
# 기록 손상이 유효 JSON(list/str/num)이면 `.get`/순회 크래시 → None 으로 대체.
# ════════════════════════════════════════════════════════════════════════

def test_active_slot_test_cmd_non_dict_json_returns_none(board, monkeypatch):
    """기록이 dict 아닌 유효 JSON(list) → None (fail-soft·크래시 안 함)."""
    import json
    monkeypatch.setattr(lease_store, "session_name", lambda _home, override=None: "me")
    pm_paths.leases_file(pm_paths.home_at(board.REPO)).parent.mkdir(parents=True, exist_ok=True)
    pm_paths.leases_file(pm_paths.home_at(board.REPO)).write_text(json.dumps(["not", "a", "dict"]), encoding="utf-8")
    assert regression._active_slot_test_cmd(pm_paths.home_at(board.REPO)) is None


def test_active_slot_test_cmd_scalar_json_returns_none(board, monkeypatch):
    """기록이 스칼라 JSON(숫자) → None (fail-soft)."""
    import json
    monkeypatch.setattr(lease_store, "session_name", lambda _home, override=None: "me")
    pm_paths.leases_file(pm_paths.home_at(board.REPO)).parent.mkdir(parents=True, exist_ok=True)
    pm_paths.leases_file(pm_paths.home_at(board.REPO)).write_text(json.dumps(42), encoding="utf-8")
    assert regression._active_slot_test_cmd(pm_paths.home_at(board.REPO)) is None


def test_active_slot_test_cmd_non_list_leases_returns_none(board, monkeypatch):
    """leases 키가 list 아님(dict) → None (순회 전 가드·fail-soft)."""
    import json
    monkeypatch.setattr(lease_store, "session_name", lambda _home, override=None: "me")
    pm_paths.leases_file(pm_paths.home_at(board.REPO)).parent.mkdir(parents=True, exist_ok=True)
    pm_paths.leases_file(pm_paths.home_at(board.REPO)).write_text(json.dumps({"leases": {"bad": "shape"}}), encoding="utf-8")
    assert regression._active_slot_test_cmd(pm_paths.home_at(board.REPO)) is None


# ════════════════════════════════════════════════════════════════════════
# _active_slot_path — 활성 슬롯 worktree 경로 해소 (T-0122 · ADR-0026)
# board 는 worktree_pool 을 import 하지 않고 슬롯 대여 기록 *파일* 을 직접 read.
# ════════════════════════════════════════════════════════════════════════

def test_active_slot_path_matches_session_leased(board, monkeypatch):
    """활성 슬롯(session 매칭·state=leased)의 slot 을 REPO/slot 절대경로로 돌려준다."""
    monkeypatch.setattr(lease_store, "session_name", lambda _home, override=None: "me")
    _write_records(board, _lease_row(slot="work/A_1", repo="A", session="me"))
    assert regression._active_slot_path(pm_paths.home_at(board.REPO)) == str(board.REPO / "work/A_1")


def test_active_slot_path_absent_records_returns_none(board):
    """슬롯 대여 기록 부재 → None (솔로 무영향·호출부가 REPO 로 대체)."""
    assert not pm_paths.leases_file(pm_paths.home_at(board.REPO)).exists()
    assert regression._active_slot_path(pm_paths.home_at(board.REPO)) is None


def test_active_slot_path_parse_failure_returns_none(board):
    """기록 파싱 실패(손상 JSON) → None (fail-soft·에러로 죽지 않음)."""
    pm_paths.leases_file(pm_paths.home_at(board.REPO)).parent.mkdir(parents=True, exist_ok=True)
    pm_paths.leases_file(pm_paths.home_at(board.REPO)).write_text("{ not json", encoding="utf-8")
    assert regression._active_slot_path(pm_paths.home_at(board.REPO)) is None


def test_active_slot_path_session_mismatch_returns_none(board, monkeypatch):
    """다른 session 의 leased 슬롯은 무시 → None (session 매칭 정확성)."""
    monkeypatch.setattr(lease_store, "session_name", lambda _home, override=None: "me")
    _write_records(board, _lease_row(slot="work/A_1", repo="A", session="other"))
    assert regression._active_slot_path(pm_paths.home_at(board.REPO)) is None


def test_active_slot_path_non_leased_returns_none(board, monkeypatch):
    """idle 슬롯(state!=leased)은 무시 → None."""
    monkeypatch.setattr(lease_store, "session_name", lambda _home, override=None: "me")
    _write_records(board, _lease_row(slot="work/A_1", repo="A", session="me", state="idle"))
    assert regression._active_slot_path(pm_paths.home_at(board.REPO)) is None


def test_active_slot_path_empty_slot_returns_none(board, monkeypatch):
    """매칭 행의 slot 이 비어 있으면 None (다음 레이어[REPO] 로 대체)."""
    monkeypatch.setattr(lease_store, "session_name", lambda _home, override=None: "me")
    _write_records(board, _lease_row(slot=None, repo="A", session="me"))
    assert regression._active_slot_path(pm_paths.home_at(board.REPO)) is None


def test_active_slot_path_first_match_wins(board, monkeypatch):
    """ambiguous(매칭 다수)는 _active_slot_test_cmd 와 동일 규칙 — 첫 매칭."""
    monkeypatch.setattr(lease_store, "session_name", lambda _home, override=None: "me")
    _write_records(board,
                  _lease_row(slot="work/A_1", repo="A", session="me"),
                  _lease_row(slot="work/A_2", repo="A", session="me"))
    assert regression._active_slot_path(pm_paths.home_at(board.REPO)) == str(board.REPO / "work/A_1")


def test_active_slot_path_non_dict_json_returns_none(board, monkeypatch):
    """비-dict JSON → None (fail-soft 가드·isinstance)."""
    import json
    monkeypatch.setattr(lease_store, "session_name", lambda _home, override=None: "me")
    pm_paths.leases_file(pm_paths.home_at(board.REPO)).parent.mkdir(parents=True, exist_ok=True)
    pm_paths.leases_file(pm_paths.home_at(board.REPO)).write_text(json.dumps(["not", "a", "dict"]), encoding="utf-8")
    assert regression._active_slot_path(pm_paths.home_at(board.REPO)) is None


# ════════════════════════════════════════════════════════════════════════
# _regression_cwd — cwd 교체 지점 (주입 → REPO 기본 · 슬롯 우회 없음)
# ════════════════════════════════════════════════════════════════════════

def test_regression_cwd_default_is_repo(board):
    """미주입+슬롯없음(솔로/multi-PM-미연결) → REPO 기본 (additive·솔로 무변경)."""
    assert not pm_paths.leases_file(pm_paths.home_at(board.REPO)).exists()
    assert regression._regression_cwd(pm_paths.home_at(board.REPO)) == str(board.REPO)
    assert regression._regression_cwd(pm_paths.home_at(board.REPO), None) == str(board.REPO)


def test_regression_cwd_injected_path_wins(board):
    """주입(CLI --cwd·worktree 경로) 시 그 경로를 쓴다."""
    worktree = str(board._tmp / "work" / "service-a_1")
    assert regression._regression_cwd(pm_paths.home_at(board.REPO), worktree) == worktree


def test_regression_cwd_empty_string_falls_back_to_repo(board):
    """빈 문자열 주입은 falsy → REPO 로 대체 (교체 지점의 방어적 기본)."""
    assert regression._regression_cwd(pm_paths.home_at(board.REPO), "") == str(board.REPO)


# ════════════════════════════════════════════════════════════════════════
# areas_set_cell — board_lock 하 비파괴 in-place 셀 변경 (T-0417·ADR-0072)
# ════════════════════════════════════════════════════════════════════════

# 구 헤더 5칸(per-repo·ADR-0014) — `protected` 칼럼 자체가 없다.
_5COL_HEADER = (
    "# Area Registry\n\n"
    "> 주석 줄 (보존 대상)\n\n"
    "| repo | prefix | git | test_cmd | owner |\n"
    "|---|---|---|---|---|\n"
    "| service-a | PAY | git@x:a.git | pytest -q | alice |\n"
    "| service-b | ACC | git@x:b.git | go test ./... | bob |\n"
)

# 구 헤더 6칸(base·T-0075) — `protected` 없음.
_6COL_HEADER = (
    "| repo | prefix | git | test_cmd | owner | base |\n"
    "|---|---|---|---|---|---|\n"
    "| service-a | PAY | git@x:a.git | pytest -q | alice | develop |\n"
)

# 구 헤더 7칸(protected·T-0076) — `area_owner` 없음(범용 칼럼 경로 검증용).
_7COL_HEADER = (
    "| repo | prefix | git | test_cmd | owner | base | protected |\n"
    "|---|---|---|---|---|---|---|\n"
    "| service-a | PAY | git@x:a.git | pytest -q | alice | develop | main |\n"
)


def test_areas_set_cell_replaces_existing_value(board):
    """기존 `protected` 값을 제자리 교체하고 (old, new) 를 돌려준다."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_AREA_OWNER_SCHEMA, encoding="utf-8")
    assert areas_registry.areas_set_cell(pm_paths.home_at(board.REPO), "service-a", "protected", "main,release") == (
        "main", "main,release")
    assert areas_store._repo_protected(pm_paths.home_at(board.REPO), "service-a") == ["main", "release"]
    # 다른 행은 불변(첫 행만 바뀐다).
    assert areas_store._repo_protected(pm_paths.home_at(board.REPO), "service-b") == list(areas_rules.DEFAULT_PROTECTED)


def test_areas_set_cell_fills_empty_column(board):
    """빈 `protected` 칼럼(기본값으로 대체 중)을 명시값으로 채운다 — old 는 빈 문자열."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_AREA_OWNER_SCHEMA, encoding="utf-8")
    assert areas_registry.areas_set_cell(pm_paths.home_at(board.REPO), "service-b", "protected", "main,develop") == (
        "", "main,develop")
    assert areas_store._repo_protected(pm_paths.home_at(board.REPO), "service-b") == ["main", "develop"]


def test_areas_set_cell_clearing_restores_default_fallback(board):
    """빈 값으로 되돌리면 `_repo_protected` 가 다시 DEFAULT_PROTECTED 로 대체한다."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_AREA_OWNER_SCHEMA, encoding="utf-8")
    areas_registry.areas_set_cell(pm_paths.home_at(board.REPO), "service-a", "protected", "")
    assert areas_store._repo_protected(pm_paths.home_at(board.REPO), "service-a") == list(areas_rules.DEFAULT_PROTECTED)


def test_areas_set_cell_upgrades_5col_header_to_canonical(board):
    """구 5칸 헤더는 첫 setter 호출에 canonical 8칼럼 헤더+구분선으로 업그레이드된다(비파괴)."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_5COL_HEADER, encoding="utf-8")
    areas_registry.areas_set_cell(pm_paths.home_at(board.REPO), "service-a", "protected", "main,release")
    text = pm_paths.areas_file(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8")
    assert areas_store._areas_header_line() in text
    assert areas_store._areas_separator_line() in text
    assert areas_store._repo_protected(pm_paths.home_at(board.REPO), "service-a") == ["main", "release"]
    # 기존 칼럼·타 행·주석 보존.
    row = areas_store._areas_row_for_prefix(pm_paths.home_at(board.REPO), "PAY")
    assert row["git"] == "git@x:a.git" and row["test_cmd"] == "pytest -q"
    assert "> 주석 줄 (보존 대상)" in text
    assert areas_store._repo_protected(pm_paths.home_at(board.REPO), "service-b") == list(areas_rules.DEFAULT_PROTECTED)


def test_areas_set_cell_upgrades_6col_header_to_canonical(board):
    """구 6칸(base) 헤더도 canonical 8칼럼으로 업그레이드 — base 값 보존."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_6COL_HEADER, encoding="utf-8")
    areas_registry.areas_set_cell(pm_paths.home_at(board.REPO), "service-a", "protected", "main")
    assert areas_store._areas_header_line() in pm_paths.areas_file(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8")
    assert areas_store._repo_base(pm_paths.home_at(board.REPO), "service-a") == "develop"
    assert areas_store._repo_protected(pm_paths.home_at(board.REPO), "service-a") == ["main"]


def test_areas_set_cell_upgrades_7col_header_for_missing_column(board):
    """구 7칸(protected) 헤더에 `area_owner` 를 쓰면 canonical 8칼럼 업그레이드 — 범용 칼럼."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_7COL_HEADER, encoding="utf-8")
    assert areas_registry.areas_set_cell(pm_paths.home_at(board.REPO), "service-a", "area_owner", "alice") == ("", "alice")
    assert areas_store._areas_header_line() in pm_paths.areas_file(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8")
    assert _area_owner(board, "service-a") == "alice"
    assert areas_store._repo_protected(pm_paths.home_at(board.REPO), "service-a") == ["main"]   # 기존 칼럼 불변


def test_areas_set_cell_7col_header_no_upgrade_needed(board):
    """헤더에 그 칼럼이 이미 있으면 헤더/구분선은 verbatim(불필요한 업그레이드 없음)."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_7COL_HEADER, encoding="utf-8")
    areas_registry.areas_set_cell(pm_paths.home_at(board.REPO), "service-a", "protected", "main,develop")
    text = pm_paths.areas_file(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8")
    assert "| repo | prefix | git | test_cmd | owner | base | protected |" in text
    assert areas_store._areas_header_line() not in text
    assert areas_store._repo_protected(pm_paths.home_at(board.REPO), "service-a") == ["main", "develop"]


def test_areas_set_cell_wider_row_uses_canonical_index(board):
    """비-canonical 구 헤더(3칸) 아래 canonical 8칸 row 는 canonical 인덱스로 매핑한다.

    T-0168 이 잡았던 칼럼 오매핑 클래스 — 헤더 폭으로 읽으면 엉뚱한 셀(`test_cmd` 등)을
    protected 로 오인한다. 읽기(`_parse_areas`)와 **같은** 규칙(공용 헬퍼)이어야 한다.
    """
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(
        "| prefix | area | owner |\n"
        "|---|---|---|\n"
        "| PAY | 결제 | alice |\n"
        "| service-a | PAY | git@x:a.git | pytest -q | alice | develop | main | alice |\n",
        encoding="utf-8")
    assert areas_registry.areas_set_cell(pm_paths.home_at(board.REPO), "service-a", "protected", "release") == (
        "main", "release")
    row = areas_store._parse_areas(pm_paths.home_at(board.REPO))[1][1]
    assert row["protected"] == "release"
    assert row["test_cmd"] == "pytest -q"      # 오매핑 없음 — 이웃 셀 불변
    assert row["area_owner"] == "alice"


def test_areas_set_cell_preserves_crlf_comments_and_other_rows(board):
    """CRLF 줄 종결자·주석·빈 줄·타 행을 verbatim 보존한다(비파괴)."""
    original = (
        "# Area Registry\r\n"
        "\r\n"
        "> 주석\r\n"
        "| repo | prefix | git | test_cmd | owner | base | protected | area_owner |\r\n"
        "|---|---|---|---|---|---|---|---|\r\n"
        "| service-a | PAY | g | pytest -q | alice | develop | main | alice |\r\n"
        "| service-b | ACC | g2 | go test | bob | main | main,develop | bob |\r\n"
    )
    with pm_paths.areas_file(pm_paths.home_at(board.REPO)).open("w", encoding="utf-8", newline="") as fh:
        fh.write(original)
    areas_registry.areas_set_cell(pm_paths.home_at(board.REPO), "service-a", "protected", "main,release")
    with pm_paths.areas_file(pm_paths.home_at(board.REPO)).open("r", encoding="utf-8", newline="") as fh:
        text = fh.read()
    assert text.count("\r\n") == original.count("\r\n")
    assert "> 주석\r\n" in text
    assert "| service-b | ACC | g2 | go test | bob | main | main,develop | bob |\r\n" in text
    assert "| service-a | PAY | g | pytest -q | alice | develop | main,release | alice |\r\n" in text


def test_areas_set_cell_duplicate_rows_fail_loud_without_write(board):
    """같은 repo 행이 2개면 `AreasDuplicateRepo` — 파일은 1바이트도 안 바뀐다(부작용 0)."""
    original = (
        "| repo | prefix | git | test_cmd | owner | base | protected | area_owner |\n"
        "|---|---|---|---|---|---|---|---|\n"
        "| service-a | PAY | g | pytest -q | alice | develop | main | alice |\n"
        "| service-a | PAY | g | pytest -q | alice | develop | develop | alice |\n"
    )
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(original, encoding="utf-8")
    with pytest.raises(areas_rules.AreasDuplicateRepo) as exc:
        areas_registry.areas_set_cell(pm_paths.home_at(board.REPO), "service-a", "protected", "release")
    assert exc.value.count == 2
    assert pm_paths.areas_file(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8") == original


def test_areas_set_cell_unregistered_repo_fail_loud_without_write(board):
    """미등록 repo 는 `AreasRepoNotFound` — 행을 만들어내지 않는다(등록은 append 소관)."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_AREA_OWNER_SCHEMA, encoding="utf-8")
    with pytest.raises(areas_rules.AreasRepoNotFound):
        areas_registry.areas_set_cell(pm_paths.home_at(board.REPO), "nope", "protected", "main")
    assert pm_paths.areas_file(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8") == _AREA_OWNER_SCHEMA


def test_areas_set_cell_absent_registry_fail_loud(board):
    """areas.md 부재(솔로)도 `AreasRepoNotFound` — 레지스트리를 새로 만들지 않는다."""
    with pytest.raises(areas_rules.AreasRepoNotFound):
        areas_registry.areas_set_cell(pm_paths.home_at(board.REPO), "service-a", "protected", "main")
    assert not pm_paths.areas_file(pm_paths.home_at(board.REPO)).exists()


def test_areas_set_cell_idempotent_same_value_does_not_write(board, monkeypatch):
    """같은 값 재설정은 no-op — 원자 교체(atomic write)를 아예 부르지 않는다(멱등)."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_AREA_OWNER_SCHEMA, encoding="utf-8")
    calls: list = []
    real_replace = fs.atomic_replace
    _patch_atomic_replace(
        monkeypatch, board,
        lambda src, dst: (calls.append((src, dst)), real_replace(src, dst))[1])
    assert areas_registry.areas_set_cell(pm_paths.home_at(board.REPO), "service-a", "protected", "main") == ("main", "main")
    assert calls == []
    assert pm_paths.areas_file(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8") == _AREA_OWNER_SCHEMA
    # 대조군 — 실제 변경은 atomic write 를 탄다.
    areas_registry.areas_set_cell(pm_paths.home_at(board.REPO), "service-a", "protected", "release")
    assert len(calls) == 1


def test_areas_set_cell_write_is_atomic_and_leaves_no_temp(board):
    """temp + 원자 교체 함수(`atomic_replace`)로 교체하고 `.tmp` 잔재를 남기지 않는다 (ADR-0012)."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_AREA_OWNER_SCHEMA, encoding="utf-8")
    areas_registry.areas_set_cell(pm_paths.home_at(board.REPO), "service-a", "protected", "release")
    leftovers = list(pm_paths.areas_file(pm_paths.home_at(board.REPO)).parent.glob("*.tmp"))
    assert leftovers == []


def test_areas_set_cell_strips_value(board):
    """값은 strip 해서 기록한다 — 범용 백엔드라 호출자 정규화를 가정하지 않는다."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_AREA_OWNER_SCHEMA, encoding="utf-8")
    assert areas_registry.areas_set_cell(pm_paths.home_at(board.REPO), "service-a", "protected", "  main,release  ") == (
        "main", "main,release")
    assert "| main,release |" in pm_paths.areas_file(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8")


def test_areas_set_cell_removes_temp_on_write_failure(board, monkeypatch):
    """쓰기 실패로 원자 교체에 못 가도 `.tmp` 잔재를 남기지 않는다(try/finally)."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_AREA_OWNER_SCHEMA, encoding="utf-8")
    override = fs

    def boom(src, dst):
        # Windows 분기가 실패에서 내는 클래스 그대로(OSError 서브클래스).
        raise override.AtomicReplaceError("disk full")

    _patch_atomic_replace(monkeypatch, board, boom)
    with pytest.raises(OSError):
        areas_registry.areas_set_cell(pm_paths.home_at(board.REPO), "service-a", "protected", "release")
    assert list(pm_paths.areas_file(pm_paths.home_at(board.REPO)).parent.glob("*.tmp")) == []
    assert pm_paths.areas_file(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8") == _AREA_OWNER_SCHEMA


def test_areas_set_cell_rejects_unknown_column(board):
    """canonical 칼럼이 아니면 ValueError — 오타 칼럼으로 표를 넓히지 않는다."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_AREA_OWNER_SCHEMA, encoding="utf-8")
    with pytest.raises(ValueError):
        areas_registry.areas_set_cell(pm_paths.home_at(board.REPO), "service-a", "protectedd", "main")


def test_areas_set_cell_rejects_pipe_and_newline_in_value(board):
    """`|`·개행 값은 ValueError — markdown 표 corruption 차단."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_AREA_OWNER_SCHEMA, encoding="utf-8")
    for bad in ("main|develop", "main\ndevelop"):
        with pytest.raises(ValueError):
            areas_registry.areas_set_cell(pm_paths.home_at(board.REPO), "service-a", "protected", bad)
    assert pm_paths.areas_file(pm_paths.home_at(board.REPO)).read_text(encoding="utf-8") == _AREA_OWNER_SCHEMA


def test_areas_set_cell_holds_board_lock(board, monkeypatch):
    """셀 변경 write 는 `board_lock()` 구간 안에서 일어난다 (areas_append 와 직렬화·ADR-0012)."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_AREA_OWNER_SCHEMA, encoding="utf-8")
    events: list[str] = []
    real_lock = fs.board_lock

    import contextlib

    @contextlib.contextmanager
    def spy_lock(_home):
        events.append("lock")
        with real_lock(_home):
            yield
        events.append("unlock")

    monkeypatch.setattr(fs, "board_lock", spy_lock)
    real_replace = fs.atomic_replace
    _patch_atomic_replace(
        monkeypatch, board,
        lambda src, dst: (events.append("write"), real_replace(src, dst))[1])
    areas_registry.areas_set_cell(pm_paths.home_at(board.REPO), "service-a", "protected", "release")
    assert events == ["lock", "write", "unlock"]


# ── areas-duplicate-repo lint advisory (ADR-0072·never-block) ────────────────

def test_lint_areas_duplicate_repo_reports_duplicates(board):
    """중복 repo 행을 advisory 로 드러낸다(자동 병합 없음·사람 판정)."""
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(
        "| repo | prefix | git | test_cmd | owner | base | protected | area_owner |\n"
        "|---|---|---|---|---|---|---|---|\n"
        "| service-a | PAY | g | pytest -q | alice | develop | main | alice |\n"
        "| service-a | PAY | g | pytest -q | alice | develop | develop | alice |\n"
        "| service-b | ACC | g2 | go test | bob |  |  |  |\n",
        encoding="utf-8")
    issues = areas_lint.lint_areas_duplicate_repo(pm_paths.home_at(board.REPO))
    assert [(name, kind) for name, kind, _detail in issues] == [
        ("service-a", "areas-duplicate-repo")]
    assert "2개" in issues[0][2]


def test_lint_areas_duplicate_repo_clean_registry_is_silent(board):
    """중복이 없으면 빈 결과 — areas.md 부재(솔로)도 빈 결과."""
    assert areas_lint.lint_areas_duplicate_repo(pm_paths.home_at(board.REPO)) == []
    pm_paths.areas_file(pm_paths.home_at(board.REPO)).write_text(_AREA_OWNER_SCHEMA, encoding="utf-8")
    assert areas_lint.lint_areas_duplicate_repo(pm_paths.home_at(board.REPO)) == []


def test_areas_duplicate_repo_is_advisory_never_blocks(board):
    """kind 가 `_ADVISORY_LINT_KINDS` 등재 — `lint --blocking` 종료코드에 기여하지 않는다."""
    assert "areas-duplicate-repo" in board_lint._ADVISORY_LINT_KINDS


# ════════════════════════════════════════════════════════════════════════
# hermetic 입증 — 실 루트 areas.md 무오염
# ════════════════════════════════════════════════════════════════════════

def test_real_root_areas_md_untouched(board):
    """이 모듈 실행이 실 루트 areas.md 를 만들지 않았음을 입증한다 (hermetic 가드).

    루트는 솔로(areas.md 부재). 앞선 테스트가 monkeypatch 없이 실 AREAS_FILE 에 썼다면
    여기서 실 루트 areas.md 가 존재할 것.
    """
    assert not REAL_AREAS.exists(), (
        f"실 루트 areas.md 가 생성됨 ({REAL_AREAS}) — hermetic 격리 위반")
