"""`pm-config verify <대상> [<값>]` — 검증 방법 보기·정하기.

대상은 저장소(`<repo>`, areas.md 열 `verify`) 또는 슬롯(`work/<repo>_<N>`, 대여 행 `verify`)이다.
값을 생략하면 보기, 주면 쓰기다. 쓰기는 값이 `verify_rules.parse` 를 통과해야 하고 그 `render`
결과만 저장한다. 틀리면 아무 파일도 바꾸지 않는다.
"""
from __future__ import annotations

import argparse
import sys

from pm_engine.app import areas_registry, board_sync, repo_protection, verification
from pm_engine.app import worktree_pool
from pm_engine.domain import areas_rules, identity_args, verify_rules
from pm_engine.infra import areas_store, pm_paths, pool_store


# 슬롯 값을 지워 저장소 값을 물려받게 하는 값 (슬롯 대상에서만 쓴다).
INHERIT = "inherit"
UNSET_LABEL = "(정하지 않음)"
INHERITED_LABEL = "(물려받음)"
_SOURCE_LABELS = {verify_rules.LAYER_SLOT: "슬롯", verify_rules.LAYER_REPO: "저장소"}
_SLOT_TARGET_SEPARATORS = ("/", "\\")
_SYNC_MESSAGE = "verify"
CONSOLE_GUIDE = (f"검증 방법 보기·정하기: {repo_protection._FACADE_PROG} verify "
                 "<repo 또는 work/<repo>_<N>> [<값>]")


def describe(resolved: verify_rules.Resolved) -> str:
    """적용 값과 출처 한 줄 — 정하지 않음이면 `(정하지 않음)`."""
    if resolved.value is None:
        return UNSET_LABEL
    return f"{verify_rules.render(resolved.value)} (출처: {_SOURCE_LABELS[resolved.source]})"


def _refuse(message: str) -> int:
    print(f"[중단] {message}", file=sys.stderr)
    return 1


def _set_commands(target: str) -> str:
    prog = repo_protection._FACADE_PROG
    return (f"`{prog} verify {target} none` 또는 "
            f"`{prog} verify {target} \"command: <명령>\"`")


def _repo_row_count(home, repo: str) -> int:
    _header, rows = areas_store._parse_areas(home)
    return sum(1 for row in rows if row.get("repo") == repo)


def _repo_missing(repo: str) -> int:
    return _refuse(
        f"areas.md 에 repo {repo!r} 행이 없다 — 검증 값은 등록된 저장소에만 정한다. 먼저 "
        f"`{repo_protection._FACADE_PROG} repo add {repo} --git <url>` 로 등록하라. "
        f"슬롯이면 work/{repo} 처럼 work/ 를 붙여 적는다.")


def _slot_missing(slot: str) -> int:
    return _refuse(
        f"슬롯 {slot!r} 의 대여 기록이 없다 — `{repo_protection._FACADE_PROG} status` 로 슬롯 이름을 본다.")


def _empty_value() -> int:
    return _refuse(
        "빈 값은 쓸 수 없다 — `none` 또는 `command: <명령>` 을 적는다. 저장소 값을 정하지 않음으로 "
        "되돌리는 형식은 없다(잘못 정한 값은 다른 값을 적어 바꾼다).")


def _show_repo(home, repo: str) -> int:
    if _repo_row_count(home, repo) == 0:
        return _repo_missing(repo)
    repo_text = areas_store._repo_verify(home, repo)
    try:
        repo_value = verify_rules.parse(repo_text, layer=verify_rules.LAYER_REPO)
    except verify_rules.VerifyNotationError as exc:
        return _refuse(str(exc.with_target(repo)))
    print(f"저장소 {repo} 검증 값: {repo_text if repo_value is not None else UNSET_LABEL}")
    for lease in pool_store.list_leases(home):
        if lease.repo != repo:
            continue
        try:
            resolved = verification.effective_for(lease, repo_text)
        except verify_rules.VerifyNotationError as exc:
            return _refuse(str(exc))
        print(f"  {lease.slot}: {describe(resolved)}")
    if repo_value is None:
        print(f"정하는 명령: {_set_commands(repo)}")
    return 0


def _show_slot(home, slot: str) -> int:
    lease = pool_store.read_lease_strict(home, slot)
    if lease is None:
        return _slot_missing(slot)
    try:
        resolved = verification.resolve(home, lease.repo, slot)
    except verify_rules.VerifyNotationError as exc:
        return _refuse(str(exc))
    repo_text = areas_store._repo_verify(home, lease.repo)
    print(f"슬롯 {slot} (repo={lease.repo})")
    print(f"  슬롯 값: {lease.verify or INHERITED_LABEL}")
    print(f"  저장소 값: {repo_text or UNSET_LABEL}")
    print(f"  적용 값: {describe(resolved)}")
    if resolved.value is None:
        print(f"정하는 명령: {_set_commands(slot)} (저장소 값: {_set_commands(lease.repo)})")
    return 0


def _write_repo(home, repo: str, value: str) -> int:
    if not value.strip():
        return _empty_value()
    if value.strip() == INHERIT:
        return _refuse(
            f"저장소 값에는 `{INHERIT}` 를 쓸 수 없다(물려받기는 슬롯 값에만 있다). "
            f"{_set_commands(repo)} 로 정한다.")
    try:
        parsed = verify_rules.parse(value, layer=verify_rules.LAYER_REPO)
    except verify_rules.VerifyNotationError as exc:
        return _refuse(str(exc))
    new_text = verify_rules.render(parsed)
    try:
        old_text, _new = areas_registry.areas_set_cell(home, repo, "verify", new_text)
    except areas_rules.AreasRepoNotFound:
        return _repo_missing(repo)
    except areas_rules.AreasDuplicateRepo as exc:
        return _refuse(
            f"areas.md 에 repo {repo!r} 행이 {exc.count}개 있다(중복) — 어느 행을 고쳐야 하는지 기계가 "
            "정할 수 없다(리졸버는 first-match). areas.md 는 바꾸지 않았다. 한 행만 남기고 수동 정리한 "
            "뒤 다시 실행하라(`board.py lint` 의 `areas-duplicate-repo` 권고가 같은 상태를 알린다).")
    board_sync._board_git_sync_best_effort(home, _SYNC_MESSAGE, (pm_paths.areas_file(home),))
    print(f"✓ areas.md verify 갱신: {repo}  {old_text or UNSET_LABEL} → {new_text}")
    return 0


def _write_slot(home, slot: str, value: str) -> int:
    if not value.strip():
        return _empty_value()
    lease = pool_store.read_lease_strict(home, slot)
    if lease is None:
        return _slot_missing(slot)
    if value.strip() == INHERIT:
        parsed = None
    else:
        try:
            parsed = verify_rules.parse(value, layer=verify_rules.LAYER_SLOT)
        except verify_rules.VerifyNotationError as exc:
            return _refuse(str(exc))
    try:
        updated = worktree_pool.set_verify(home, slot, parsed)
    except KeyError:
        return _slot_missing(slot)
    if parsed is None:
        print(f"✓ 슬롯 {slot} verify 지움 (저장소 값을 물려받는다)")
    else:
        print(f"✓ 슬롯 {slot} verify 갱신: {lease.verify or INHERITED_LABEL} → {updated.verify}")
    return 0


def cmd_verify(home, args: argparse.Namespace) -> int:
    """`verify <대상> [<값>]` — 값 생략은 보기, 값이 있으면 쓰기(빈 문자열도 쓰기로 보고 거부)."""
    target = args.target
    value = args.value
    if any(separator in target for separator in _SLOT_TARGET_SEPARATORS):
        slot = identity_args.normalize_slot_value(target)
        return _show_slot(home, slot) if value is None else _write_slot(home, slot, value)
    if not areas_rules._validate_repo_name(target):
        return _refuse(
            f"repo 이름 {target!r} 형식 위반 — 허용: 영숫자로 시작, 이후 영숫자/`_`/`-` "
            "(정규식 `^[A-Za-z0-9][A-Za-z0-9_-]*$`). 슬롯은 `work/<repo>_<N>` 으로 적는다.")
    return _show_repo(home, target) if value is None else _write_repo(home, target, value)
