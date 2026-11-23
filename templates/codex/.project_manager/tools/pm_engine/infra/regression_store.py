"""회귀·라이브 시험 기록 파일 (층: infra).

회귀 기록 쓰기와 기록 경로 해소(보호 훅 engine-root 정렬)를 소유한다.
"""
from __future__ import annotations

import hashlib
import json
import re
from pathlib import Path

from pm_engine.domain import identity_args
from pm_engine.infra import fs, git, pm_paths


def _write_regression_flag(flag: Path, record: dict) -> None:
    """회귀 기록의 **단일 쓰기 지점** — 원자로 교체한다."""
    flag.parent.mkdir(parents=True, exist_ok=True)
    fs.write_json_atomic(flag, record)


def _regression_flag_for(home, session: str | None, *, local_dir: Path | None = None, workspace: str | None = None) -> Path:
    """작업공간은 정규 slot의 SHA-256, 단일 실행은 기존 기록 좌표를 사용한다."""
    if workspace is not None:
        slot = identity_args.normalize_slot_value(workspace)
        key = hashlib.sha256(slot.encode("utf-8")).hexdigest()
        return (local_dir or home.local_dir) / f"regression-workspace-{key}.json"
    if local_dir is None and not session:
        return pm_paths.regression_flag(home)
    base = local_dir or home.local_dir
    if not session:
        return base / "regression.json"
    slug = re.sub(r"[^A-Za-z0-9._-]+", "_", session)
    return base / f"regression-{slug}.json"


# ── live-test 기록 위치 = 훅 read 위치 정렬 (two-git 단일 소스) ─────────────
# `live-test record` 는 push 보호훅이 읽는 **바로 그** live-test.json 에 기록해야 한다. 훅은 repo 의
# git `core.hooksPath` 에 설치돼(worktree_pool.install_protected_hook), 같은 디렉토리의 sidecar
# `engine-root`(PM 홈 REPO 절대경로 1줄)로 `<engine-root>/.project_manager/tools/board.py` 를 해소하고
# 그 사본의 `.local/live-test.json` 을 `live-test check` 로 읽는다(worktree_pool `_PROTECTED_PRE_PUSH_HOOK`).
# two-git 토폴로지(PM 홈+worktree)에서 record 를 호출된 사본의 `REPO/.local` 에 그냥 쓰면,
# worktree board.py 로 record 할 때 훅이 안 읽는 worktree `.local` 에 조용히 기록→pass 위장→push
# 순간에야 불일치로 드러난다. 그래서 record 도 훅과 **동일한 engine-root
# sidecar 해소**를 공유해 같은 파일에 기록한다(단일 소스). live-test 보호훅이 없는 홈이면 현행
# `REPO/.local` 로 대체해 채택자 무변경.
_LG_ENGINE_ROOT = "engine-root"  # 프레임워크 push 보호훅 활성 → PM 홈 .local (단일 소스).
_LG_NO_HOOK = "no-hook"          # live-test 보호훅 없음 → 호출된 사본 REPO/.local (현행 대체 무변경).
_LG_BROKEN = "broken"            # 훅 sidecar 존재하나 engine-root 무효 → fail-loud(false-green 차단).


def _resolve_live_test_flag(home, cwd: str) -> tuple[Path, str]:
    """record 가 기록할 live-test.json 경로 = **push 보호훅이 읽는 파일**로 정렬한다.

    보호훅(`_PROTECTED_PRE_PUSH_HOOK`)과 동일 해소를 공유한다 — repo(`cwd`)의 git
    `core.hooksPath` 옆 sidecar `engine-root`(PM 홈 REPO 절대경로 1줄)를 읽어, 그 root 에
    board.py 가 실재하면(훅의 `[ -f "$engine_root/.../board.py" ]` fail-closed 검사와 동일
    검증) `<engine-root>/.project_manager/.local/live-test.json` 을 돌려준다. 반환:
      - (PM 홈 .local live-test.json, `_LG_ENGINE_ROOT`) — 훅 활성·단일 소스.
      - (`pm_paths.live_test_flag`, `_LG_NO_HOOK`) — live-test 보호훅 없음(현행 대체 무변경).
      - (`pm_paths.live_test_flag`, `_LG_BROKEN`) — 훅 sidecar 는 있으나 engine-root 무효(빈값/board.py
        부재). 이땐 훅 read 위치와 기록 위치가 갈릴 수 있어 호출부가 fail-loud 로 거부한다.
    """
    hooks_path = git._git_config_get(cwd, "core.hooksPath")
    if not hooks_path:
        return pm_paths.live_test_flag(home), _LG_NO_HOOK
    # 상대 `core.hooksPath` 는 git 이 worktree root(=`cwd`) 기준으로 해소한다(프로세스 cwd 아님).
    # 프레임워크 설치는 절대경로라 평시 무영향이나, 수동/상대 설정 방어로 git 시맨틱을 미러.
    hp = Path(hooks_path)
    if not hp.is_absolute():
        hp = Path(cwd) / hp
    sidecar = hp / "engine-root"
    if not sidecar.is_file():
        # `core.hooksPath` 는 있으나 engine-root sidecar 부재 = live-test 보호훅 아님(예: PM 홈
        # 자신의 회귀 훅·채택자 custom 훅) → 훅이 없을 때의 대체(오탐 fail-loud 방지).
        return pm_paths.live_test_flag(home), _LG_NO_HOOK
    lines = fs.read_text_shared(sidecar, encoding="utf-8").splitlines()
    engine_root = lines[0].strip() if lines else ""
    if not engine_root:
        return pm_paths.live_test_flag(home), _LG_BROKEN
    root = Path(engine_root)
    if not (root / ".project_manager" / "tools" / "board.py").is_file():
        return pm_paths.live_test_flag(home), _LG_BROKEN
    return root / ".project_manager" / ".local" / "live-test.json", _LG_ENGINE_ROOT


def _resolve_regression_flag(home, cwd: str) -> tuple[Path, str]:
    """regression 증거를 live-test 와 같은 engine-root `.local` 좌표로 해소한다.

    보호훅 two-git 구성에서는 regression과 live-test 가 서로 다른 clone-local 파일을 읽으면
    platform 증거가 있어도 release가 legacy no-platform으로 통과할 수 있다. 훅이 없는 솔로
    구성은 기존 `LOCAL_DIR`을 그대로 쓴다. broken sidecar 판정도 live-test 와 공유한다.
    """
    # 단위/채택 트리 중 `.git` 자체가 없는 경로는 hooksPath도 가질 수 없다. git subprocess를
    # 불필요하게 늘리지 않고 기존 clone-local 좌표를 그대로 쓴다.
    if not (Path(cwd) / ".git").exists():
        return _regression_flag_for(home, None), _LG_NO_HOOK
    live_test_flag, mode = _resolve_live_test_flag(home, cwd)
    local_dir = live_test_flag.parent if mode == _LG_ENGINE_ROOT else home.local_dir
    return _regression_flag_for(home, None, local_dir=local_dir), mode


def _sidecar_document(path: Path) -> dict | None:
    """기계 기록 sidecar 한 개를 읽는다 — 부재·손상·비-dict 는 None(판정 없음)."""
    try:
        data = json.loads(fs.read_text_shared(path, encoding="utf-8"))
    except (OSError, UnicodeError, json.JSONDecodeError):
        return None
    return data if isinstance(data, dict) else None
