//! 위임 검증 값과 설계 시험 계약 모으기 (Python `app/review_evidence.py` 의 `DelegateVerification`·`delegate_verification`·
//! `architect_tests_from_rounds`). PM 확인 절 쓰기(`append_pm_review_confirmation`)는 R4-10 이 옮긴다.

use crate::ctx::Ctx;
use crate::delegate_copy_store::CopyError;
use crate::paths::display;
use crate::verification::{resolve, tree_target};
use crate::worktree_pool::{SlotOpError, SlotRefusal};
use pm_core::review_contract::{parse_architect_tests, ArchitectTest, ContractError};
use pm_core::round_rules::Round;
use pm_core::verify_rules::{Resolved, VerifyValue};
use std::path::Path;

/// 위임 대상 트리의 적용 검증 값 — 저장소 이름과 해소 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelegateVerification {
    pub repo: String,
    pub resolved: Resolved,
}

impl DelegateVerification {
    /// 명령 실행이면 그 명령, 아니면(없음·정하지 않음) None.
    pub fn command(&self) -> Option<&str> {
        match &self.resolved.value {
            Some(VerifyValue::Command(command)) => Some(command),
            _ => None,
        }
    }

    /// 적용 값이 없다(정하지 않음).
    pub fn unset(&self) -> bool {
        self.resolved.value.is_none()
    }
}

/// `delegate_verification(home, tree)` — 저장소 최상위 `tree` 의 적용 검증 값(검증 대상이 아니면 None). 표기 오류와 대상 트리
/// 아님만 위임 거절로 바꾸고 대여 기록 손상과 그 밖의 실패는 엔진 오류다.
pub fn delegate_verification(ctx: &Ctx, tree: &Path) -> Result<Option<DelegateVerification>, CopyError> {
    let refusal = |detail: String| CopyError::delegate(format!("검증 방법을 해소하지 못했습니다: {}: {detail}", display(tree)));
    let target = match tree_target(ctx, tree)? {
        Ok(Some(target)) => target,
        Ok(None) => return Ok(None),
        Err(error) => return Err(refusal(error.to_string())),
    };
    let (repo, slot) = target;
    match resolve(ctx, &repo, slot.as_deref()) {
        Ok(resolved) => Ok(Some(DelegateVerification { repo, resolved })),
        Err(SlotOpError::Refused(SlotRefusal::VerifyNotation(error))) => Err(refusal(error.to_string())),
        Err(error) => Err(error.into()),
    }
}

/// `architect_tests_from_rounds(rounds, required=)` — 빈 양식 그대로가 아닌 마지막 architect 라운드의 시험 계약. 계약이 없으면
/// `required` 면 거절, 아니면 빈 목록이다. 계약 블록 오류는 그 글의 거절, 깊이 초과는 엔진 오류다.
pub fn architect_tests_from_rounds(rounds: &[Round], required: bool) -> Result<Vec<ArchitectTest>, CopyError> {
    let mut latest: Option<&Round> = None;
    for item in rounds.iter().filter(|item| item.role == "architect" && !item.pending) {
        if latest.is_none_or(|current| item.ordinal > current.ordinal) {
            latest = Some(item);
        }
    }
    let tests = match latest {
        Some(round) => parse_architect_tests(&round.text).map_err(contract_error)?,
        None => None,
    };
    match tests {
        Some(tests) => Ok(tests),
        None if required => Err(CopyError::delegate(
            "developer 착수 전 architect 테스트 계약이 없습니다. 검증 방법이 명령 실행이라 설계 라운드 계약이 필요합니다(붙일 시험이 없으면 빈 tests 와 no_tests_reason)",
        )),
        None => Ok(Vec::new()),
    }
}

/// 계약 함수 실패 — 리뷰·위임 오류는 그 글의 거절, 엔진 오류는 그대로.
pub(crate) fn contract_error(error: ContractError) -> CopyError {
    match error {
        ContractError::Engine(error) => error.into(),
        other => CopyError::delegate(other.message().to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round(ordinal: u64, role: &str, text: &str, pending: bool) -> Round {
        Round { ordinal, role: role.into(), file_name: format!("{ordinal:02}-{role}.md"), text: text.into(), pending }
    }

    const CONTRACT: &str = "```pm-architect-tests-v1\n{\"version\":1,\"tests\":[{\"id\":\"AT-001\",\"target\":\"tests/test_x.py\",\"command\":\"python3 -m pytest tests/test_x.py\",\"expected\":\"1 passed\",\"negative\":\"빠지면 실패\"}]}\n```\n";

    /// 빈 양식 그대로인 architect 라운드는 계약이 아니고, 마지막 산출 라운드의 계약을 쓴다. 명령 검증이면 계약이 필수다.
    #[test]
    fn latest_filled_architect_round_is_the_contract() {
        let rounds = vec![round(1, "architect", CONTRACT, false), round(4, "architect", "seed", true)];
        let tests = architect_tests_from_rounds(&rounds, true).unwrap();
        assert_eq!(tests.len(), 1);
        assert_eq!(tests[0].id, "AT-001");
        let seed_only = vec![round(1, "architect", "seed", true)];
        assert_eq!(architect_tests_from_rounds(&seed_only, false).unwrap(), Vec::new());
        let error = architect_tests_from_rounds(&seed_only, true).unwrap_err().to_string();
        assert!(error.starts_with("developer 착수 전 architect 테스트 계약이 없습니다."), "{error}");
        let no_block = vec![round(1, "architect", "설계 글만", false)];
        assert!(architect_tests_from_rounds(&no_block, true).is_err());
    }
}
