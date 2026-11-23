"""설계 계약 수집, 위임 검증 판정, PM 확인 기입 (층: app)."""
from __future__ import annotations

from typing import NamedTuple
from pathlib import Path
from collections.abc import Sequence
from pm_engine.domain import delegate_errors
from pm_engine.infra import fs
from pm_engine.infra import pm_paths
from pm_engine.domain import review_contract
from pm_engine.app import round_maintenance
from pm_engine.app import round_form
from pm_engine.infra import ticket_store
from pm_engine.app import verification
from pm_engine.domain import verify_rules



class DelegateVerification(NamedTuple):
    """위임 대상 트리의 적용 검증 값 — 저장소 이름(`repo`)과 해소 결과(`resolved`)."""

    repo: str
    resolved: verify_rules.Resolved

    @property
    def command(self) -> str | None:
        """명령 실행이면 그 명령, 아니면(없음·정하지 않음) None."""
        value = self.resolved.value
        if value is None or value.method != verify_rules.METHOD_COMMAND:
            return None
        return value.command

    @property
    def unset(self) -> bool:
        """적용 값이 없다(정하지 않음)."""
        return self.resolved.value is None


def delegate_verification(home, tree) -> DelegateVerification | None:
    """위임 대상 트리 `tree`(저장소 최상위)의 적용 검증 값 — 검증 대상 아님이면 None.

    준비·architect 돌려받기·developer 돌려받기·cross 안내가 이 함수 하나로 "명령이 있는가"를
    판정한다. 슬롯 값이 저장소 값보다 먼저다(`verification.resolve`). 표기 오류와 대상 트리 아님만
    위임 오류로 바꿔 올린다 — 대여 기록 손상과 그 밖의 예외는 잡지 않는다.
    """
    try:
        target = verification.tree_target(home, tree)
        if target is None:
            return None
        repo, slot = target
        resolved = verification.resolve(home, repo, slot)
    except (verification.VerifyTargetError, verify_rules.VerifyNotationError) as exc:
        raise delegate_errors.DelegateError(f"검증 방법을 해소하지 못했습니다: {tree}: {exc}") from exc
    return DelegateVerification(repo, resolved)


def architect_tests_from_rounds(
    rounds: Sequence, *, required: bool,
) -> tuple[review_contract.ArchitectTest, ...]:
    """마지막 architect 산출의 테스트 계약.

    계약이 없으면(architect 라운드 없음·블록 없음·빈 양식 그대로) `required` 면 거부하고 아니면 빈
    tuple 이다. `required` 는 호출부가 적용 검증 값(명령 실행)으로 정한다.
    """
    candidates = [
        item for item in rounds
        if item.role == "architect" and not getattr(item, "pending", False)
    ]
    tests = None
    if candidates:
        latest = max(candidates, key=lambda item: item.ordinal)
        tests = review_contract.parse_architect_tests(latest.text)
    if tests is not None:
        return tests
    if required:
        raise delegate_errors.DelegateError(
            "developer 착수 전 architect 테스트 계약이 없습니다. 검증 방법이 명령 실행이라 설계 라운드 "
            "계약이 필요합니다(붙일 시험이 없으면 빈 tests 와 no_tests_reason)"
        )
    return ()


def append_pm_review_confirmation(
    home, ticket: str, section: str, *, rounds: Sequence | None = None,
) -> Path:
    """확인 절을 티켓 명세 PM 영역에 append/동일 round 병합하고 board-git 에 싣는다.

    명세 쓰기 함수는 새로 만들지 않는다 — 기존 조합(`ticket_store.load_ticket` →
    `ticket_store.dump_ticket_atomic` → `round_maintenance._rounds_mutation_sync_paths`)을 그대로 쓴다.
    """
    changed = False
    with fs.board_lock(home):
        found = ticket_store.find_ticket_exact(home, ticket)
        if found is None:
            raise delegate_errors.DelegateError(f"ticket not found: {ticket}")
        _status, path = found
        fm, body = ticket_store.load_ticket(path)
        if rounds is None:
            rounds = round_form.load_rounds(
                pm_paths.tickets_dir(home), ticket, ticket_text=body,
            )
        merged, changed = review_contract._merge_pm_review_confirmation_section(
            body, section, rounds=rounds,
        )
        if changed:
            ticket_store.dump_ticket_atomic(path, fm, merged)
    if changed:
        round_maintenance._rounds_mutation_sync_paths(home, f"pm-review confirmation {ticket}", (path,))
    return path
