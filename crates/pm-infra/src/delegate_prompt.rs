//! 위임 역할 머리말과 라운드 산출 자리 안내 (Python `app/delegate_prompt.py`, R4-08 이 넘긴 5정의).
//!
//! 머리말은 역할 첫 줄, 공통 금지 문구, code-reviewer 면 리뷰 형식 안내다. 산출 자리 안내는 준비(R4-08)가 확정한 실값(사본 경로,
//! 다음 finding ID, developer 검증 문단)으로 쓰고, 모든 시도(전체 본문, 재개 바뀐 부분, 새로 다시, 대체 하네스)의 프롬프트가 같은
//! 함수를 지난다.

use crate::paths::display;
use pm_core::delegate_errors::DelegateError;
use pm_core::delegate_prompt_rules::{developer_verification_note, prohibition, role_identity};
use pm_core::delegate_rounds::{ClusterCopyPlan, TicketCopyPlan, TICKET_COPY_ROUNDS_DIRNAME, TICKET_COPY_SPEC_NAME};
use pm_core::install_rules::adapter_directories;
use pm_core::review::{next_finding_id_notice, INTERNAL_REVIEW_ROLE};
use pm_core::review_contract::internal_review_format_preamble;

const DEVELOPER_ROLE: &str = "developer";

/// `_role_preamble(role, adapter_directories)` — 역할 첫 줄, 금지 문구, code-reviewer 면 리뷰 형식 안내. 어댑터 폴더는 컴파일된 등록 표
/// 하나라 프롬프트와 끝 판정이 같은 값을 쓴다. 모르는 역할은 거절이다(인자 해석이 막아 닿지 않는다).
pub fn role_preamble(role: &str) -> Result<String, DelegateError> {
    let identity = role_identity(role).ok_or_else(|| DelegateError::new(format!("모르는 위임 역할: {role}")))?;
    let mut lines = vec![identity.to_string(), prohibition(&adapter_directories())];
    if role == INTERNAL_REVIEW_ROLE {
        lines.push(internal_review_format_preamble());
    }
    Ok(lines.join("\n"))
}

/// `_ticket_copy_preamble(plan)` — 이 위임의 산출 자리 안내(사본 하나).
fn ticket_copy_preamble(plan: &TicketCopyPlan) -> String {
    let mut seat = format!(
        "라운드 산출 기록: 이 위임의 산출은 {} **하나에만** 쓴다(첫 줄 헤더는 그대로 두고 그 아래 빈 양식을 채운다). 같은 디렉터리의 \
         `{TICKET_COPY_SPEC_NAME}`(티켓 명세)와 `{TICKET_COPY_ROUNDS_DIRNAME}/`(이전 라운드)는 **읽기 전용**이다. PM 홈 티켓은 편집하지 마라. \
         이 파일은 응답과 별개로 종료 시 엔진이 돌려받는다.",
        display(&plan.path)
    );
    if plan.role == DEVELOPER_ROLE {
        if let Some(note) = developer_verification_note(plan.verification.as_ref()) {
            seat.push('\n');
            seat.push_str(&note);
        }
    }
    if !plan.next_finding_id.is_empty() {
        seat.push_str("\nfinding ID: ");
        seat.push_str(&next_finding_id_notice(&plan.next_finding_id));
    }
    seat
}

/// `_cluster_copy_preamble(plan)` — 묶음 산출 자리 안내(티켓마다 자기 라운드 파일 하나, 다음 finding ID 도 티켓마다).
fn cluster_copy_preamble(plan: &ClusterCopyPlan) -> String {
    let seats: Vec<String> = plan
        .rounds
        .iter()
        .map(|round| {
            let mut line = format!("- {}: {}", round.ticket, display(&round.path));
            if !round.next_finding_id.is_empty() {
                line.push_str("\n  finding ID: ");
                line.push_str(&next_finding_id_notice(&round.next_finding_id));
            }
            line
        })
        .collect();
    format!(
        "라운드 산출 기록: 이 위임의 산출은 아래 티켓별 라운드 파일에만 쓴다(첫 줄 헤더는 그대로 두고 그 아래 빈 양식을 채운다). 티켓 하나에 \
         대한 지적은 그 티켓의 파일에만 적는다.\n{}\n같은 디렉터리의 `{TICKET_COPY_SPEC_NAME}`(티켓 명세)와 `{TICKET_COPY_ROUNDS_DIRNAME}/`(이전 \
         라운드)는 **읽기 전용**이다. PM 홈 티켓은 편집하지 마라. 이 파일들은 응답과 별개로 종료 시 엔진이 돌려받는다.",
        seats.join("\n")
    )
}

/// `_round_copy_preamble(ticket_copy, cluster_plan)` — 이 실행의 산출 자리 안내. 묶음이면 묶음 안내, 사본 하나면 그 안내, 자리가 없으면
/// None.
pub fn round_copy_preamble(ticket_copy: Option<&TicketCopyPlan>, cluster: Option<&ClusterCopyPlan>) -> Option<String> {
    match (cluster, ticket_copy) {
        (Some(cluster), _) => Some(cluster_copy_preamble(cluster)),
        (None, Some(plan)) => Some(ticket_copy_preamble(plan)),
        (None, None) => None,
    }
}

/// `_with_ticket_copy_preamble(prompt, ticket_copy, cluster_plan)` — 안내를 앞에 붙인다. 자리가 없거나 이미 안내가 든 프롬프트는
/// 그대로다.
pub fn with_round_copy_preamble(prompt: &str, ticket_copy: Option<&TicketCopyPlan>, cluster: Option<&ClusterCopyPlan>) -> String {
    match round_copy_preamble(ticket_copy, cluster) {
        Some(note) if !prompt.contains(&note) => format!("{note}\n\n{prompt}"),
        _ => prompt.to_string(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use pm_core::delegate_prompt_rules::ROLE_IDENTITIES;
    use pm_core::verify_rules::{Layer, Resolved, VerifyValue};
    use std::path::{Path, PathBuf};

    pub(crate) fn plan(dir: &Path, ticket: &str, role: &str, next_finding_id: &str, verification: Option<Resolved>) -> TicketCopyPlan {
        TicketCopyPlan {
            path: dir.join(ticket).join(format!("01-{role}.md")),
            run_dir: dir.join(ticket),
            ticket: ticket.into(),
            role: role.into(),
            ordinal: 1,
            board_path: dir.join("board").join(ticket).join(format!("01-{role}.md")),
            run_id: "c".repeat(32),
            next_finding_id: next_finding_id.into(),
            verification,
            cluster: "C-plain".into(),
            cluster_run_dir: dir.to_path_buf(),
        }
    }

    /// `test_role_preambles_cover_all_four_roles`·`test_role_preambles_include_prohibition_phrases`·
    /// `test_role_preamble_carries_no_regression_paragraph`·`test_t0658_code_reviewer_role_preamble_contains_parser_derived_contract`.
    #[test]
    fn role_preambles_carry_identity_prohibition_and_review_format() {
        let prohibition_text = prohibition(&adapter_directories());
        for (role, identity) in ROLE_IDENTITIES {
            let text = role_preamble(role).unwrap();
            assert!(text.starts_with(identity), "{role}");
            assert_eq!(text.matches(&prohibition_text).count(), 1, "{role}");
            for directory in adapter_directories() {
                assert!(text.contains(directory), "{role}: {directory}");
            }
            assert!(!text.contains("검증:") && !text.contains("rc=0"), "{role}");
            assert_eq!(text.contains(&internal_review_format_preamble()), role == INTERNAL_REVIEW_ROLE, "{role}");
        }
        assert_eq!(role_preamble("additional-reviewer").unwrap_err().message(), "모르는 위임 역할: additional-reviewer");
    }

    /// `test_developer_copy_preamble_states_the_prepared_verification`(검증 넷)과 리뷰어는 검증 문단을 싣지 않음.
    #[test]
    fn developer_copy_preamble_states_the_prepared_verification() {
        let dir = PathBuf::from("/run");
        let command = Resolved { value: Some(VerifyValue::Command("cargo test -q".into())), source: Some(Layer::Repo) };
        let unset = Resolved { value: None, source: None };
        let none = Resolved { value: Some(VerifyValue::None), source: Some(Layer::Repo) };
        let text = |verification: Option<Resolved>, role: &str| round_copy_preamble(Some(&plan(&dir, "T-7810", role, "", verification)), None).unwrap();
        let commanded = text(Some(command.clone()), "developer");
        assert!(commanded.contains("검증 명령은 `cargo test -q` 이다") && commanded.contains("정확히 1회 실행") && commanded.contains("`rc=0`"));
        assert!(text(Some(unset), "developer").contains("검증 방법이 정해지지 않아 이 라운드는 돌려받기에서 멈춘다"));
        assert!(!text(Some(none), "developer").contains("검증:"));
        assert!(!text(None, "developer").contains("검증:"));
        assert!(!text(Some(command), "code-reviewer").contains("검증:"));
    }

    /// `test_all_prompt_wires_get_the_same_round_preamble` — 사본 경로·명세·이전 라운드 안내, 모든 시도에 같은 안내, 두 번 붙지 않음,
    /// finding ID 실값.
    #[test]
    fn all_prompt_wires_get_the_same_round_preamble() {
        let dir = PathBuf::from("/run");
        let seat = plan(&dir, "T-3001", "developer", "", None);
        let note = round_copy_preamble(Some(&seat), None).unwrap();
        assert!(note.contains(&display(&seat.path)) && note.contains(TICKET_COPY_SPEC_NAME) && note.contains(TICKET_COPY_ROUNDS_DIRNAME));
        assert!(note.contains("(첫 줄 헤더는 그대로 두고 그 아래 빈 양식을 채운다)"));
        assert!(note.ends_with("이 파일은 응답과 별개로 종료 시 엔진이 돌려받는다."));
        for prompt in ["full payload", "resume 바뀐 부분", "fallback"] {
            assert_eq!(with_round_copy_preamble(prompt, Some(&seat), None), format!("{note}\n\n{prompt}"));
        }
        let once = with_round_copy_preamble("full payload", Some(&seat), None);
        assert_eq!(with_round_copy_preamble(&once, Some(&seat), None), once);
        assert_eq!(with_round_copy_preamble("p", None, None), "p");
        let review = plan(&dir, "T-3001", "code-reviewer", "F-007", None);
        assert!(round_copy_preamble(Some(&review), None).unwrap().ends_with(&format!("\nfinding ID: {}", next_finding_id_notice("F-007"))));
    }

    /// `test_cluster_round_preamble_states_where_each_ticket_writes` — 묶음은 티켓마다 자기 파일과 finding ID, 묶음이 사본 하나보다 먼저.
    #[test]
    fn cluster_round_preamble_states_where_each_ticket_writes() {
        let dir = PathBuf::from("/run");
        let rounds = vec![plan(&dir, "T-3101", "code-reviewer", "F-001", None), plan(&dir, "T-3102", "code-reviewer", "", None)];
        let cluster = ClusterCopyPlan { run_dir: dir.clone(), cluster: "C-plain".into(), run_id: "d".repeat(32), role: "code-reviewer".into(), rounds };
        let note = round_copy_preamble(Some(&cluster.rounds[0]), Some(&cluster)).unwrap();
        assert!(note.contains("(첫 줄 헤더는 그대로 두고 그 아래 빈 양식을 채운다)"));
        assert!(note.contains(&format!("- T-3101: {}\n  finding ID: {}\n- T-3102: {}\n", display(&cluster.rounds[0].path), next_finding_id_notice("F-001"), display(&cluster.rounds[1].path))));
        assert!(note.ends_with("이 파일들은 응답과 별개로 종료 시 엔진이 돌려받는다."));
    }
}
