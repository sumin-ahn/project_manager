"""작업 폴더(슬롯) 행 미리 넣기 — hermetic 테스트가 "슬롯이 있는 홈" 구성을 실 대여 기록으로 재현한다.

정체성 해소·핸드오프 승인 대상값·회귀 cwd 가 전부 대여 기록의 슬롯 행에서 오므로, 행이 없는
tmp 홈은 "아직 작업 폴더가 없는 홈"이고 귀속 조작이 fail-loud 한다. 이 헬퍼가 그 행 하나를 실
파일로 깔아 준다(조립 dict 아님).

세션 키는 tmp 디렉토리 이름과 무관한 고정값(`SESSION`)이라 단언이 결정적이다 — 슬롯 정체성은
경로가 아니라 행의 `session` 값에서 온다.
"""
from __future__ import annotations

import json
import tempfile
from pathlib import Path

SLOT_REPO = "proj"
SESSION = f"{SLOT_REPO}_1"
SLOT = f"work/{SLOT_REPO}_1"


def lease_row(*, slot: str = SLOT, repo: str = SLOT_REPO,
              session: str = SESSION) -> dict:
    """슬롯 lease 행 1개 (엔진이 등록 시 쓰는 canonical 키 집합)."""
    return {
        "slot": slot,
        "repo": repo,
        "session": session,
        "started": "2026-08-22T00:00:00+00:00",
        "state": "leased",
        "bound": True,
    }


def seed_slot(repo_root: Path, *, slot: str = SLOT, repo: str = SLOT_REPO,
              session: str = SESSION, tasks: list | None = None) -> Path:
    """`repo_root` 를 작업 폴더 1개짜리 홈으로 만든다 — lease 대여 기록 파일 경로를 반환한다."""
    records = Path(repo_root) / ".project_manager" / ".local" / "worktree-leases.json"
    records.parent.mkdir(parents=True, exist_ok=True)
    records.write_text(
        json.dumps(
            {"leases": [lease_row(slot=slot, repo=repo, session=session)],
             "tasks": tasks or []},
            ensure_ascii=False, indent=2,
        ) + "\n",
        encoding="utf-8",
    )
    return records


def seed_areas(repo_root: Path, *, repo: str = SLOT_REPO) -> Path:
    """`repo_root` 의 areas.md 에 repo 행 1개를 깐다 (등록 repo 정확히 1개 구성)."""
    areas = Path(repo_root) / ".project_manager" / "areas.md"
    areas.parent.mkdir(parents=True, exist_ok=True)
    areas.write_text(
        "# Area Registry\n\n"
        "| repo | prefix | git | verify | owner | base | protected | area_owner |\n"
        "|---|---|---|---|---|---|---|---|\n"
        f"| {repo} |  |  |  |  |  |  |  |\n",
        encoding="utf-8",
    )
    return areas


# 대역(worktree_pool mock) 풀이 내는 슬롯 경로의 뿌리 — 0단계 실재 검사가 `.exists()` 로
# 판정하므로 **실재하는** 디렉터리여야 한다(대여 기록 행이 폴더 부재를 대신 통과시키던 예외는
# 삭제됐다). 임시물은 프로젝트 안 `.project_manager/.local/tmp` 아래에 만든다.
_FAKE_SLOT_ROOT: "Path | None" = None


def fake_slot_path(slot: str) -> Path:
    """대역 풀용 슬롯 경로 — 호출 시 만들어 두고 그 경로를 낸다."""
    global _FAKE_SLOT_ROOT
    if _FAKE_SLOT_ROOT is None:
        base = Path(__file__).resolve().parents[1] / ".project_manager" / ".local" / "tmp"
        base.mkdir(parents=True, exist_ok=True)
        _FAKE_SLOT_ROOT = Path(tempfile.mkdtemp(prefix="fake-slots-", dir=base))
    path = _FAKE_SLOT_ROOT / slot
    path.mkdir(parents=True, exist_ok=True)
    return path


def remove_fake_slot_root() -> None:
    """이 프로세스가 만든 대역 슬롯 뿌리를 지운다 — 시험 세션이 끝날 때 conftest 가 부른다."""
    global _FAKE_SLOT_ROOT
    if _FAKE_SLOT_ROOT is None:
        return
    from pm_engine.infra import fs
    fs.force_rmtree(_FAKE_SLOT_ROOT)
    _FAKE_SLOT_ROOT = None
