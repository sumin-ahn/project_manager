//! 위임 검증 값과 설계 시험 계약 모으기 (Python `app/review_evidence.py` 의 `DelegateVerification`·`delegate_verification`·
//! `architect_tests_from_rounds`)와 PM 확인 절 쓰기(`append_pm_review_confirmation`, R4-08 이 넘겨 R4-10 이 옮김).

use crate::ctx::Ctx;
use crate::delegate_copy_store::CopyError;
use crate::paths::display;
use crate::verification::{resolve, tree_target};
use crate::worktree_pool::{SlotOpError, SlotRefusal};
use pm_core::review_contract::{parse_architect_tests, ArchitectTest, ContractError};
use pm_core::round_rules::Round;
use pm_core::verify_rules::{Resolved, VerifyValue};
use pm_core::delegate_errors::DelegateError;
use pm_core::exit::{EngineError, PmError};
use pm_core::review::ReviewError;
use pm_core::review_contract::merge_pm_review_confirmation_section;
use std::path::{Path, PathBuf};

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

/// `append_pm_review_confirmation` 의 실패 — 리뷰 거절(병합 충돌·위조), 위임 거절(티켓 없음), 엔진 오류.
#[derive(Debug)]
pub enum ReviewEvidenceError {
    Review(ReviewError),
    Refused(DelegateError),
    Engine(EngineError),
}

impl From<PmError> for ReviewEvidenceError {
    fn from(error: PmError) -> Self {
        match error {
            PmError::Engine(error) => ReviewEvidenceError::Engine(error),
            PmError::Reject(text) => ReviewEvidenceError::Refused(DelegateError::new(text)),
        }
    }
}

impl From<EngineError> for ReviewEvidenceError {
    fn from(error: EngineError) -> Self {
        ReviewEvidenceError::Engine(error)
    }
}

/// `append_pm_review_confirmation(home, ticket, section, rounds=)` — board 잠금 안에서 명세를 다시 읽어 확인 절을 덧붙이거나 같은
/// developer round 블록에 빠진 PM 소유 행을 병합하고(R4-02 `merge_pm_review_confirmation_section`), 바뀌었으면 잠금 밖에서
/// `pm-review confirmation <티켓>` 으로 board 에 싣는다. 충돌·위조 행은 아무것도 쓰지 않고 거절한다. 돌려주는 값은 명세 경로다.
pub fn append_pm_review_confirmation(ctx: &Ctx, ticket: &str, section: &str, rounds: &[Round]) -> Result<PathBuf, ReviewEvidenceError> {
    let locked = crate::fs::board_lock(&ctx.home, || -> Result<Result<(PathBuf, bool), ReviewEvidenceError>, PmError> {
        let Some((_, path)) = crate::ticket_store::find_ticket_exact(&ctx.home, ticket)? else {
            return Ok(Err(ReviewEvidenceError::Refused(DelegateError::new(format!("ticket not found: {ticket}")))));
        };
        let (fm, body) = crate::ticket_store::load_ticket(&path).map_err(|error| EngineError::new(error.type_name(), error.to_string()))?;
        let (merged, changed) = match merge_pm_review_confirmation_section(&body, section, rounds) {
            Ok(merged) => merged,
            Err(error) => return Ok(Err(ReviewEvidenceError::Review(error))),
        };
        if changed {
            crate::ticket_store::dump_ticket(&path, &fm, &merged).map_err(EngineError::from)?;
        }
        Ok(Ok((path, changed)))
    })?;
    let (path, changed) = locked?;
    if changed {
        crate::round_maintenance::rounds_mutation_sync_paths(
            &ctx.home,
            ctx.git,
            ctx.env,
            ctx.clock,
            ctx.out,
            &format!("pm-review confirmation {ticket}"),
            std::slice::from_ref(&path),
        )?;
    }
    Ok(path)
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

    #[allow(dead_code)]
    mod review_fixture {
        include!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/review_fixture.rs"));
    }

    use crate::board_git::testhome::hermetic_env;
    use crate::out::{Encoding, Out, Sink};
    use pm_core::review::MachineConfirmation;
    use pm_core::review_contract::{render_pm_review_confirmation_section, PM_REVIEW_CONFIRMATION_SECTION};
    use pm_core::review_state::parse_pm_review_accepted;

    const FRONT: &str = "---\nid: T-0001\ntitle: t\nstatus: open\n---\n# T-0001\n\n## 목표\nx\n";

    /// board git 없는 임시 홈 하나에 명세 `T-0001`(머리말 + PM 영역 글)을 두고 `body` 를 부른다.
    fn with_spec<T>(pm_area: &str, body: impl FnOnce(&Ctx, &Path) -> T) -> T {
        let dir = crate::tempdir::TempDir::new();
        let root = crate::paths::resolve_lenient(dir.path()).unwrap();
        let open = root.join(".project_manager/board/tickets/open");
        std::fs::create_dir_all(&open).unwrap();
        std::fs::create_dir_all(root.join(".project_manager/.local")).unwrap();
        let spec = open.join("T-0001-t.md");
        std::fs::write(&spec, format!("{FRONT}\n{pm_area}")).unwrap();
        let env = hermetic_env(&root);
        let git = crate::git::RealGit::new(&env).unwrap();
        let sink = || Sink { writer: Box::new(std::io::sink()), terminal: false, encoding: Encoding::Utf8 };
        let out = Out::new(sink(), sink());
        let board = root.join(".project_manager/board");
        let ctx = Ctx {
            home: crate::paths::home_at(&root, None, Some(&board)).unwrap(),
            cwd: &root,
            env: &env,
            git: &git,
            out: &out,
            clock: &crate::clock::SystemClock,
        };
        body(&ctx, &spec)
    }

    fn row(id: &str, status: &str, command: &str, observed: &str) -> (u64, MachineConfirmation) {
        (2, MachineConfirmation { id: id.into(), status: status.into(), command: command.into(), observed: observed.into(), round: 2 })
    }

    /// `test_confirmation_is_appended_to_the_pm_area_of_the_spec`·`test_written_confirmation_section_round_trips_through_the_parser` —
    /// 확인 절이 명세 PM 영역 끝에 붙고(머리말 그대로) 파서가 다시 읽어 accepted 남은 것이 닫힌다.
    #[test]
    fn confirmation_is_appended_and_round_trips() {
        let (spec, rounds) = review_fixture::accepted_ticket("echo hi", "hi");
        with_spec(&spec, |ctx, path| {
            let section = render_pm_review_confirmation_section(&[row("F-001", "resolved", "echo hi", "rc=0\nhi")]);
            assert!(section.starts_with(PM_REVIEW_CONFIRMATION_SECTION));
            assert_eq!(append_pm_review_confirmation(ctx, "T-0001", &section, &rounds).unwrap(), path);
            let text = std::fs::read_to_string(path).unwrap();
            assert!(text.starts_with(FRONT) && text.contains(PM_REVIEW_CONFIRMATION_SECTION), "{text}");
            assert!(parse_pm_review_accepted(&text, &rounds).unwrap().accepted.is_empty());
            let missing = append_pm_review_confirmation(ctx, "T-0009", &section, &rounds).unwrap_err();
            assert!(matches!(missing, ReviewEvidenceError::Refused(ref error) if error.message() == "ticket not found: T-0009"), "{missing:?}");
        });
    }

    /// `test_confirmation_append_merges_missing_pm_owned_row_into_existing_round_idempotently` — 같은 round 블록에 빠진 PM 소유 행만
    /// 합치고, 두 번째 부름은 바이트가 같다.
    #[test]
    fn same_round_merge_is_idempotent() {
        let (spec, rounds) = review_fixture::partially_confirmed_pm_owned_ticket();
        with_spec(&spec, |ctx, path| {
            let section = render_pm_review_confirmation_section(&[row("F-003", "resolved", "pm-owned", review_fixture::PM_OWNED_EXPECTED)]);
            append_pm_review_confirmation(ctx, "T-0001", &section, &rounds).unwrap();
            let first = std::fs::read(path).unwrap();
            append_pm_review_confirmation(ctx, "T-0001", &section, &rounds).unwrap();
            assert_eq!(std::fs::read(path).unwrap(), first);
            let text = String::from_utf8(first).unwrap();
            assert_eq!(text.matches("```pm-review-confirmation-v1").count(), 1, "{text}");
            assert!(text.find("\"F-001\"").unwrap() < text.find("\"F-003\"").unwrap());
            assert!(parse_pm_review_accepted(&text, &rounds).unwrap().accepted.is_empty());
        });
    }

    /// `test_confirmation_same_round_merge_rejects_conflict_and_spoof_atomically` — 충돌 행과 위조 PM 소유 행은 쓰지 않고 거절.
    #[test]
    fn conflict_and_spoof_are_rejected_without_writing() {
        let (spec, rounds) = review_fixture::partially_confirmed_pm_owned_ticket();
        for (incoming, message) in [
            (row("F-001", "resolved", "echo hi", "충돌한 관측"), "기존 행과 충돌"),
            (row("F-003", "resolved", "echo spoof", review_fixture::PM_OWNED_EXPECTED), "strict PM-owned"),
        ] {
            with_spec(&spec, |ctx, path| {
                let before = std::fs::read(path).unwrap();
                let error = append_pm_review_confirmation(ctx, "T-0001", &render_pm_review_confirmation_section(&[incoming]), &rounds).unwrap_err();
                match error {
                    ReviewEvidenceError::Review(error) => assert!(error.message.contains(message), "{}", error.message),
                    other => panic!("리뷰 거절이 아님: {other:?}"),
                }
                assert_eq!(std::fs::read(path).unwrap(), before);
            });
        }
    }
}
