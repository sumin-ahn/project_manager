//! PM 확인 절 쓰기 (Python `app/review_evidence.py` 의 `append_pm_review_confirmation`).

use crate::ctx::Ctx;
use crate::record_push::{push_record, Place, Planned};
use crate::ticket_store::{read_ticket, write_ticket};
use pm_core::round_rules::Round;
use pm_core::delegate_errors::DelegateError;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::review::ReviewError;
use pm_core::review_contract::merge_pm_review_confirmation_section;
use std::path::PathBuf;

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

/// `append_pm_review_confirmation(home, ticket, section, rounds=)` — 명세를 다시 읽어 확인 절을 덧붙이거나 같은
/// developer round 블록에 빠진 PM 소유 행을 병합하고(R4-02 `merge_pm_review_confirmation_section`), 바뀌었으면
/// `pm-review confirmation <티켓>` 으로 board 에 올린다. 충돌·위조 행은 아무것도 쓰지 않고 거절한다. 돌려주는 값은 명세 경로다.
pub fn append_pm_review_confirmation(ctx: &Ctx, ticket: &str, section: &str, rounds: &[Round]) -> Result<PathBuf, ReviewEvidenceError> {
    let mut refused = None;
    let recorded = push_record(ctx, Place::Board, &mut |edits| {
        refused = None;
        let Some((_, path)) = crate::ticket_store::find_ticket_exact(&ctx.home, ticket)? else {
            refused = Some(ReviewEvidenceError::Refused(DelegateError::new(format!("ticket not found: {ticket}"))));
            return Ok(Planned::Stop(Exit::Rejected));
        };
        let (fm, body) = read_ticket(edits, &ctx.home, &path)?;
        match merge_pm_review_confirmation_section(&body, section, rounds) {
            Ok((_, false)) => {}
            Ok((merged, true)) => write_ticket(edits, &path, &fm, &merged)?,
            Err(error) => {
                refused = Some(ReviewEvidenceError::Review(error));
                return Ok(Planned::Stop(Exit::Rejected));
            }
        }
        Ok(Planned::Go { message: format!("pm-review confirmation {ticket}"), done: path })
    })?;
    match (recorded, refused) {
        (Ok(recorded), _) => Ok(recorded.done),
        (Err(_), refused) => Err(refused.expect("멈춘 plan 은 거절을 남긴다")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(dead_code)]
    mod review_fixture {
        include!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/review_fixture.rs"));
    }

    use crate::board_git::testhome::{hermetic_env, start_home, PlainDir};
    use crate::out::{Encoding, Out, Sink};
    use pm_core::review::MachineConfirmation;
    use std::path::Path;
    use pm_core::review_contract::{render_pm_review_confirmation_section, PM_REVIEW_CONFIRMATION_SECTION};
    use pm_core::review_state::parse_pm_review_accepted;

    const FRONT: &str = "---\nid: T-0001\ntitle: t\nstatus: open\n---\n# T-0001\n\n## 목표\nx\n";

    /// board 를 떼지 않은 임시 홈 하나에 명세 `T-0001`(머리말 + PM 영역 글)을 두고 `body` 를 부른다.
    fn with_spec<T>(pm_area: &str, body: impl FnOnce(&Ctx, &Path) -> T) -> T {
        let dir = PlainDir::new();
        let root = crate::paths::resolve_lenient(dir.path()).unwrap();
        let open = root.join(".project_manager/board/tickets/open");
        std::fs::create_dir_all(&open).unwrap();
        std::fs::create_dir_all(root.join(".project_manager/.local")).unwrap();
        let spec = open.join("T-0001-t.md");
        std::fs::write(&spec, format!("{FRONT}\n{pm_area}")).unwrap();
        let env = hermetic_env(&root);
        start_home(&env, &root);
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
