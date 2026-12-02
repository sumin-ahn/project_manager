"""검증 방법 해소·대상 트리 판정·실행 (층: app).

검증 값은 두 층에 적는다: 슬롯(대여 행 `verify`)과 저장소(`areas.md` 열 `verify`). 읽는 차례는
슬롯 다음 저장소이고, 판정 규칙은 `domain.verify_rules` 하나다. 기본값은 없다.
"""
from __future__ import annotations

import os
import subprocess
from pathlib import Path

from pm_engine.app import areas_registry
from pm_engine.domain import verify_rules
from pm_engine.infra import areas_store, git, pm_paths, pool_store, worktree_git


# 검증 명령이 받는 환경 — 파이썬 하위 프로세스의 입출력 인코딩을 UTF-8 로 맞춘다(Windows cp949 콘솔).
_RUN_ENV_OVERRIDES = {"PYTHONUTF8": "1", "PYTHONIOENCODING": "utf-8"}


class VerifyTargetError(Exception):
    """폴더가 검증 대상 트리로 판정되지 않는다(대여 행 없는 폴더·맞는 저장소 행이 둘 이상)."""


def resolve(home, repo: str, slot: str | None) -> verify_rules.Resolved:
    """저장소 `repo`(와 슬롯 `slot`)의 적용 검증 값과 출처.

    `slot` 이 있으면 그 대여 행의 `verify` 를 먼저 본다(행이 없으면 `KeyError`). 저장소 글은 areas.md
    `repo` 행(first-match)의 `verify` 다. 읽은 층의 표기가 틀리면 다음 층으로 넘어가지 않고 위치를 붙인
    `VerifyNotationError` 로 멈춘다.
    """
    repo_text = areas_store._repo_verify(home, repo)
    if slot is not None:
        lease = pool_store.read_lease_strict(home, slot)
        if lease is None:
            raise KeyError(slot)
        return effective_for(lease, repo_text)
    try:
        return verify_rules.effective(None, repo_text)
    except verify_rules.VerifyNotationError as exc:
        raise exc.with_target(repo) from exc


def effective_for(lease, repo_text: str | None) -> verify_rules.Resolved:
    """대여 행 하나와 그 저장소 글의 적용 값 — 틀린 값에는 위치를 붙여 다시 올린다.

    위치는 층이 슬롯이면 `lease.slot`, 저장소면 `lease.repo` 다. 슬롯 행의 적용 값을 계산하는
    소비자(`resolve`·현황 JSON·`pm-config verify` 보기·콘솔 슬롯 화면)가 모두 이 함수를 부른다.
    """
    try:
        return verify_rules.effective(lease.verify, repo_text)
    except verify_rules.VerifyNotationError as exc:
        target = lease.slot if exc.layer == verify_rules.LAYER_SLOT else lease.repo
        raise exc.with_target(target) from exc


def home_rows(home) -> list[str]:
    """이 PM 홈과 같은 저장소(git 좌표)를 가리키는 areas.md 행 이름들 — 엔진이 "이 홈의 행" 을 고르는 규칙.

    입력은 PM 홈 git 좌표(origin 주소, 없으면 PM 홈 절대경로), areas.md 의 git 칸, `.repos/*.git` 셋뿐이다
    (bare 가 있으면 bare 이름으로 좁힌다). 폴더 이름으로 행을 고르지 않는다. 검증 대상 판정
    (`_home_target`)과 init 의 알림이 같이 쓴다.
    """
    coordinate = areas_registry.self_repo_git(home)
    if coordinate is None:
        return []
    identity = git._git_remote_identity(coordinate)
    _header, rows = areas_store._parse_areas(home)
    matched = [
        row.get("repo", "") for row in rows
        if (row.get("git") or "").strip()
        and git._git_remote_identity(row["git"]) == identity
    ]
    bares = {name for name, _path in worktree_git._discover_bares(home)}
    if bares:
        matched = [name for name in matched if name in bares]
    return matched


def _home_target(home) -> tuple[str, None] | None:
    """PM 홈이 담은 등록 저장소 — 맞는 행(`home_rows`)이 하나면 `(행 이름, None)`, 없으면 None, 둘 이상이면 오류.

    좌표 값은 오류 문구에 싣지 않는다(자격증명이 섞일 수 있다).
    """
    matched = home_rows(home)
    if not matched:
        return None
    if len(matched) > 1:
        raise VerifyTargetError(
            "PM 홈 git 좌표와 같은 저장소를 가리키는 areas.md 행이 둘 이상이다: "
            f"{', '.join(matched)}. 어느 저장소 값으로 검증할지 정할 수 없다 — 한 행만 남긴다.")
    return matched[0], None


def tree_target(home, tree) -> tuple[str, str | None] | None:
    """폴더 `tree` 의 검증 대상 — 대여 행 폴더면 `(repo, slot)`, PM 홈이면 판정 결과, 그 밖은 오류.

    PM 홈은 `_home_target` 판정이다(맞는 행이 없으면 None = 검증 대상 아님). 대여 기록은 락 안에서
    strict 로 읽는다(손상은 예외로 멈춘다).
    """
    target = Path(tree).resolve()
    if target == home.root.resolve():
        return _home_target(home)
    with pool_store._lease_lock(home):
        leases = pool_store._read_records_strict(home)
    for lease in leases:
        if pm_paths.slot_path(home, lease.slot).resolve() == target:
            return lease.repo, lease.slot
    raise VerifyTargetError(
        f"{target} 는 검증 대상 트리가 아니다 — 대여 행이 있는 슬롯 폴더(work/<repo>_<N>)나 "
        "PM 홈에서 실행한다.")


def run(home, tree, command: str) -> int:
    """대상 트리 `tree` 에서 `command` 를 셸로 실행하고 rc 를 돌려준다.

    출력은 모으지 않고 상속한 표준 출력·오류로 바로 흐른다.
    """
    completed = subprocess.run(
        command, shell=True, cwd=str(tree),
        env={**os.environ, **_RUN_ENV_OVERRIDES},
    )
    return completed.returncode
