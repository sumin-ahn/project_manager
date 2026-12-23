//! 추가 리뷰어 실행·마감·돌려받기와 요약 출력 (Python `app/reviewer_collect.py`).
//!
//! 차례: 실행 조건 두 줄 → R4-07 `run_review` → (띄우기 앞 실패·자식 없는 Ctrl+C 는 환불) → 요약 → 마감(자식이 없었으면 환불) →
//! 판정 종료 코드 → 돌려받기. 돌려받기는 마감 잠금을 푼 뒤다(기록 잠금을 쥔 채 board 잠금을 잡지 않는다). Python 판과 다른 곳: 마감
//! 쓰기 실패는 경고 뒤 판정 종료 코드가 아니라 엔진 오류다(D9). 환불 실패는 원래 실패를 원인 줄로 단 엔진 오류다(D10). 돌려받을
//! 대상 티켓을 읽지 못하면 첫 finding ID 로 안내하지 않고 거절이다(D8). 돌려받기의 OS 실패는 사유 글이 아니라 엔진 오류다(D18). 닫힌
//! 표준 출력은 출력기가 버리고 끝까지 간다(D15).

use crate::clock::today_local;
use crate::ctx::Ctx;
use crate::exit_report::report;
use crate::fs::read_text_keep_newlines;
use crate::harness::delegate_run::Runtime;
use crate::out::Out;
use crate::paths::{display, tickets_dir, TargetRepoResolutionError};
use crate::review_rounds::{load_round_records, round_record_lock, round_record_path};
use crate::reviewer_prompt::load_ticket_rounds_for;
use crate::reviewer_reservation::{finish_reserved_round, refund_reserved_round, release_round_reservation, round_outcome, save_round_records, Reservation};
use crate::reviewer_run::{run_review, ReviewOutcome, ReviewRequest, ReviewRunError};
use crate::reviewer_ticket::{find_ticket_file, load_ticket_text_and_body};
use crate::round_maintenance::rounds_mutation_sync_paths;
use crate::round_store;
use crate::stores::{load_rounds, RoundsLoadError};
use crate::ticket_store::find_ticket_exact;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::home::Home;
use pm_core::review::ADDITIONAL_REVIEWER_ROLE;
use pm_core::review_contract::review_collect_problem;
use pm_core::review_state::{next_review_finding_id, review_engine_error};
use pm_core::reviewer_budget::{determine_exit_code, first_output_line, SUMMARY_UNACCOUNTED_REVIEW_TICKET};
use pm_core::round_rules::{parse_round_filename, render_round_header, RoundsError};
use pm_core::ticket_rules::is_valid_ticket_id;
use pm_pycompat::pyfmt::py_strip;
use std::path::Path;

/// 요약 구분선 `=` 의 수.
const SUMMARY_RULE_WIDTH: usize = 60;
/// 돌려받기를 받는 티켓 상태.
const COLLECTABLE_STATUSES: [&str; 2] = ["open", "claimed"];
/// 회신 추출 실패의 요약 줄과 사유 줄.
const EXTRACTION_FAILED_LINE: &str = "  ⚠ 회신 추출 실패 — 하네스 wire 에서 최종 회신을 찾지 못했습니다(리뷰 미수신 처리 · 원문 파일 확인).";
const EXTRACTION_FAILED_REASON: &str =
    "  사유: 하네스 wire 에서 최종 회신 텍스트를 추출하지 못했습니다 (회신 이벤트 부재 · 비-문자열 회신 · 형식 붕괴) — 원문 파일에 wire 전문 보존.";
/// 실패 요약 끝 줄(내부 code-reviewer 로 대신 리뷰하라는 신호).
const FALLBACK_INTERNAL: &str = "FALLBACK_INTERNAL";
/// 감시 Ctrl+C 의 종류 이름과 환불 사유.
const INTERRUPT_KIND: &str = "중단";
/// 자식 없이 끝난 결과의 환불 사유 표시가 비었을 때.
const UNKNOWN_REASON: &str = "미상";

/// `_format_verdict(ok, verdict)` — 요약 판정 줄의 글. 결과에는 늘 판정이 있어 Python 의 "미실행" 갈래는 닿지 않는다(C4).
pub fn format_verdict(outcome: &ReviewOutcome) -> &'static str {
    if !outcome.ok {
        "실패"
    } else if outcome.verdict.has_must_fix {
        "성공 → 반려 (must-fix 감지)"
    } else if outcome.verdict.has_pass {
        "성공 → 통과"
    } else {
        "성공 → 판정 불명확 (PM 확인 필요)"
    }
}

/// `print_summary(result, review_ticket)` — 결과 요약(표준 출력). 리뷰 집계 티켓 줄은 언제나 나온다.
pub fn print_summary(out: &Out, outcome: &ReviewOutcome, review_ticket: Option<&str>) {
    let rule = "=".repeat(SUMMARY_RULE_WIDTH);
    let name = &outcome.reviewer;
    out.line(&rule);
    out.line(&format!("추가 리뷰어 코드리뷰 결과 요약 [{name}]"));
    out.line(&format!("리뷰 집계 티켓: {}", review_ticket.filter(|text| !text.is_empty()).unwrap_or(SUMMARY_UNACCOUNTED_REVIEW_TICKET)));
    out.line(&rule);
    out.line("");
    out.line(&format!("[{name}] {}", format_verdict(outcome)));
    if !outcome.file.as_os_str().is_empty() {
        out.line(&format!("  원문: {}", display(&outcome.file)));
    }
    for marker in outcome.contamination.markers() {
        out.line(&format!("  ⚠ 회신 품질 의심(이번 판정 확정 불가): {marker}"));
    }
    if outcome.reply_extraction_failed {
        out.line(EXTRACTION_FAILED_LINE);
    }
    out.line("");
    if outcome.failed() {
        let reason = first_output_line(Some(&outcome.output));
        if outcome.reply_extraction_failed {
            out.line(EXTRACTION_FAILED_REASON);
        } else if !reason.is_empty() {
            out.line(&format!("  사유: {reason}"));
        }
        out.line(&format!("종합 판정: {name} 실패"));
        out.line(FALLBACK_INTERNAL);
    } else if outcome.any_must_fix() {
        out.line("종합 판정: 비-통과 (must-fix 감지 — PM 검토 필요)");
    } else if outcome.all_pass() {
        out.line("종합 판정: 통과");
    } else {
        out.line("종합 판정: 판정 불명확 (PM 확인 필요)");
    }
    out.line(&rule);
}

/// 돌려받을 대상.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CollectTarget {
    /// 대상 없음(자유 이름 리뷰 집계 티켓, 둘 다 없음).
    Nothing,
    Ticket(String),
    /// 대상이 될 이름인데 돌려받지 않는 사유.
    Skipped(String),
}

/// `_collect_target_ticket` — `--ticket` 이 있으면 그 티켓, 없으면 티켓 꼴의 리뷰 집계 티켓이 board 에 있을 때 그 티켓.
pub fn collect_target_ticket(home: &Home, ticket: Option<&str>, review_ticket: Option<&str>) -> Result<CollectTarget, EngineError> {
    if let Some(ticket) = ticket.filter(|text| !text.is_empty()) {
        return Ok(CollectTarget::Ticket(ticket.to_string()));
    }
    let Some(review_ticket) = review_ticket.filter(|name| !name.is_empty() && is_valid_ticket_id(name)) else { return Ok(CollectTarget::Nothing) };
    Ok(match find_ticket_file(home, review_ticket)? {
        Ok(_) => CollectTarget::Ticket(review_ticket.to_string()),
        Err(refusal) => CollectTarget::Skipped(format!("리뷰 집계 티켓 {review_ticket} 를 보드에서 찾지 못해 돌려받지 않았습니다: {}", refusal.0)),
    })
}

/// `_next_external_finding_id` — 돌려받을 대상 티켓의 명세와 모든 라운드에서 이번 라운드의 첫 finding ID. 대상이 없으면 None. 대상
/// 티켓을 읽지 못하면 거절이다(D8).
pub fn next_external_finding_id(home: &Home, ticket: Option<&str>, review_ticket: Option<&str>)
    -> Result<Result<Option<String>, TargetRepoResolutionError>, EngineError> {
    let CollectTarget::Ticket(target) = collect_target_ticket(home, ticket, review_ticket)? else { return Ok(Ok(None)) };
    let path = match find_ticket_file(home, &target)? {
        Ok(path) => path,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let (text, _) = match load_ticket_text_and_body(&path)? {
        Ok(loaded) => loaded,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let rounds = match load_ticket_rounds_for(home, &target, &text)? {
        Ok(rounds) => rounds,
        Err(refusal) => return Ok(Err(refusal)),
    };
    Ok(Ok(Some(next_review_finding_id(&text, ADDITIONAL_REVIEWER_ROLE, &rounds).map_err(review_engine_error)?)))
}

fn rounds_problem(error: RoundsError) -> String {
    format!("티켓 라운드 기록 실패: {error}")
}

/// `_collect_additional_reviewer_section` + `_reserve_additional_reviewer_round` — 회신을 대상 티켓의 `additional-reviewer` 라운드
/// 파일로 돌려받고 board 에 커밋한다. 돌려받지 못하면 그 사유(파일을 만들지 않는다).
pub fn collect_additional_reviewer_section(ctx: &Ctx, home: &Home, ticket: &str, outcome: &ReviewOutcome) -> Result<Option<String>, PmError> {
    let reply = if outcome.answer.is_empty() { outcome.output.as_str() } else { outcome.answer.as_str() };
    if py_strip(reply).is_empty() {
        return Ok(Some("리뷰어 회신이 비어 돌려받을 산출이 없습니다".to_string()));
    }
    let role = ADDITIONAL_REVIEWER_ROLE;
    let Some((status, path)) = find_ticket_exact(home, ticket)? else {
        return Ok(Some(format!("티켓 라운드 기록 실패: ticket not found: {ticket}")));
    };
    if !COLLECTABLE_STATUSES.contains(&status.as_str()) {
        return Ok(Some(format!("티켓 라운드 기록 실패: additional-reviewer 라운드 기록은 open/claimed 티켓만 허용: {ticket} in {status}/")));
    }
    let ticket_text = read_text_keep_newlines(&path).map_err(EngineError::from)?;
    let tickets = tickets_dir(home);
    let rounds = match load_rounds(&tickets, ticket) {
        Ok(rounds) => rounds,
        Err(RoundsLoadError::Rounds(error)) => return Ok(Some(rounds_problem(error))),
        Err(RoundsLoadError::Engine(error)) => return Err(error.into()),
    };
    if let Some(problem) = review_collect_problem(reply, &ticket_text, &rounds, role)? {
        return Ok(Some(problem));
    }
    let header = match render_round_header(role, &today_local(ctx.clock)?) {
        Ok(header) => header,
        Err(error) => return Ok(Some(rounds_problem(error))),
    };
    let content = format!("{header}\n\n{reply}{}", if reply.ends_with('\n') { "" } else { "\n" });
    let round_path = match round_store::reserve_round(home, &tickets, ticket, role, &content)? {
        Ok(round_path) => round_path,
        Err(error) => return Ok(Some(rounds_problem(error))),
    };
    let file_name = round_path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let ordinal = parse_round_filename(&file_name).map_or_else(String::new, |(ordinal, _)| ordinal.to_string());
    let message = format!("additional-reviewer {ticket} {role}");
    let at_home = Ctx { home: home.clone(), cwd: ctx.cwd, env: ctx.env, git: ctx.git, out: ctx.out, clock: ctx.clock };
    match rounds_mutation_sync_paths(&at_home, &message, std::slice::from_ref(&round_path)) {
        Err(PmError::Reject(text)) => return Ok(Some(format!("{text}. 회신은 라운드 파일에 있습니다: {}", display(&round_path)))),
        result => result?,
    }
    ctx.out.err_line(&format!(
        "[additional-reviewer] 라운드 돌려받음: {ticket} {role}[{ordinal}] → {}",
        display(&round_path)
    ));
    Ok(None)
}

/// 한 라운드의 입력.
pub struct RoundRequest<'a> {
    pub review: &'a ReviewRequest<'a>,
    pub reviewer_command: &'a str,
    pub diff_root: &'a Path,
    pub ticket: Option<&'a str>,
    pub review_ticket: Option<&'a str>,
    pub reservation: Option<&'a Reservation>,
}

/// Ctrl+C 한 줄(`[엔진 오류] KeyboardInterrupt: <글>`).
pub(crate) fn interrupt_line(out: &Out, text: &str) {
    report(out, &Err(EngineError::new(INTERRUPT_KIND, text).into()));
}

/// 띄우기 앞에서 끝난 실행의 환불(E1·E2). 환불이 실패하면 그 오류에 원래 실패를 원인 줄로 단다(D10).
fn refund_before_spawn(ctx: &Ctx, home: &Home, reservation: Option<&Reservation>, kind: &str, original: Option<&EngineError>) -> Result<(), PmError> {
    let Some(reservation) = reservation else { return Ok(()) };
    match release_round_reservation(ctx, home, reservation, &format!("스폰 전 예외 {kind}")) {
        Ok(_) => Ok(()),
        Err(PmError::Engine(error)) => Err(match original {
            Some(original) => error.caused_by(format!("{}: {}", original.kind, original.detail)),
            None => error,
        }
        .into()),
        Err(other) => Err(other),
    }
}

/// 마감(설계 7.2절) — 자식이 없었으면 환불(E3), 있었으면 예약 행 마감과 산출. 쓰기 실패는 엔진 오류다(D9).
fn finish_round(ctx: &Ctx, home: &Home, reservation: &Reservation, outcome: &ReviewOutcome) -> Result<(), PmError> {
    let produced = if outcome.started { Some(round_outcome(outcome, reservation, ctx.clock)?) } else { None };
    let path = round_record_path(home);
    let refunded = round_record_lock(home, || {
        let mut records = load_round_records(home)?;
        let refunded = match produced {
            None => refund_reserved_round(&mut records, &path, reservation, ctx.out)?,
            Some(produced) => {
                finish_reserved_round(&mut records, &path, reservation, outcome, produced, ctx.clock)?;
                false
            }
        };
        save_round_records(ctx, home, &records)?;
        Ok(refunded)
    })?;
    if refunded {
        let reason = first_output_line(Some(&outcome.output));
        ctx.out.err_line(&format!(
            "라운드 환불: 리뷰 집계 티켓 {} — 리뷰어 프로세스가 시작되지 않아 추가 리뷰어 교차검증이 **실행되지 않았습니다**(호출 0·상한/세션 호출 예산 미소진). 사유: {}",
            reservation.review_ticket,
            if reason.is_empty() { UNKNOWN_REASON } else { reason.as_str() }
        ));
    }
    Ok(())
}

/// `_run_review_round` — 예약 뒤의 실행·마감·돌려받기(설계 7장). 종료 코드는 판정 종료 코드이고 돌려받기 사유나 전달 잔재가 있으면 1 이다.
pub fn run_review_round(ctx: &Ctx, home: &Home, req: &RoundRequest, rt: &mut Runtime) -> Result<Exit, PmError> {
    let out = ctx.out;
    out.err_line(&format!(
        "[additional-reviewer] 리뷰어 실행 조건: cwd={} · env=위임 채널(pm delegate)과 같은 공용 함수",
        display(req.diff_root)
    ));
    out.err_line(&format!("추가 리뷰어 실행 중 (유료 호출): {}", req.reviewer_command));
    let outcome = match run_review(ctx, req.review, rt, &mut || {}) {
        Ok(outcome) => outcome,
        Err(ReviewRunError::BeforeSpawn(error)) => {
            refund_before_spawn(ctx, home, req.reservation, &error.kind, Some(&error))?;
            return Err(error.into());
        }
        Err(ReviewRunError::Interrupted { child_existed: false, .. }) => {
            refund_before_spawn(ctx, home, req.reservation, INTERRUPT_KIND, None)?;
            interrupt_line(out, "Ctrl+C 로 멈췄다: 리뷰어를 띄우기 전(호출 0, 라운드 예약 환불)");
            return Ok(Exit::Interrupted);
        }
        Err(ReviewRunError::Interrupted { child_existed: true, raw_path }) => {
            interrupt_line(out, &format!("Ctrl+C 로 멈췄다: 리뷰어 실행 중(raw {} 미마감, 라운드 예약은 미완으로 남는다)", display(&raw_path)));
            return Ok(Exit::Interrupted);
        }
        Err(ReviewRunError::AfterSpawn(error)) => return Err(error.into()),
    };
    print_summary(out, &outcome, req.review_ticket);
    if let Some(reservation) = req.reservation {
        finish_round(ctx, home, reservation, &outcome)?;
    }
    let mut exit = determine_exit_code(outcome.failed(), outcome.any_must_fix(), outcome.all_pass());
    let received = outcome.started && !outcome.failed();
    let target = collect_target_ticket(home, req.ticket, req.review_ticket)?;
    match &target {
        CollectTarget::Skipped(reason) => out.err_line(&format!("경고: 추가 리뷰어 산출 돌려받지 않음 — {reason}")),
        CollectTarget::Ticket(ticket) if !received => out.err_line(&format!(
            "경고: 추가 리뷰어 산출 돌려받지 않음 — {ticket}: 이번 라운드는 리뷰어 회신을 받지 못했습니다(호출 실패·타임아웃). 산출 없음이라 라운드 파일을 만들지 않습니다 · raw={}",
            display(&outcome.file)
        )),
        _ => {}
    }
    if let (CollectTarget::Ticket(ticket), true) = (&target, received) {
        if let Some(problem) = collect_additional_reviewer_section(ctx, home, ticket, &outcome)? {
            out.err_line(&format!(
                "오류: 추가 리뷰어 산출 돌려받기 문제 — {problem}\n  · 라운드 파일은 만들지 않았습니다 · 산출 원문은 raw 에 보존됩니다: {}\n  · PM 판정 전에 리뷰어에게 구조화 블록을 갖춘 회신을 다시 받으세요.",
                display(&outcome.file)
            ));
            exit = Exit::Rejected;
        }
    }
    if let Some(residue) = &outcome.transport_residue {
        out.err_line(&format!("오류: {residue}"));
        exit = Exit::Rejected;
    }
    Ok(exit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::out::{Encoding, Sink};
    use crate::harness::delegate_fixture::env_value;
    use crate::reviewer_command::AdditionalReviewArgs;
    use crate::reviewer_command_tests::copy_flow::Memory;
    use crate::reviewer_command_tests::{base_args, not_found, ReviewFlow};
    use crate::reviewer_reservation::tests::{outcome, PASS, REJECT_ONE};
    use crate::reviewer_reservation::Reservation;
    use pm_core::exit::{EngineError, PmError};
    use std::path::PathBuf;

    const RULE: &str = "============================================================";

    fn summary(outcome: &ReviewOutcome, review_ticket: Option<&str>) -> String {
        let memory = Memory::default();
        let sink = |memory: &Memory| Sink { writer: Box::new(memory.clone()), terminal: false, encoding: Encoding::Utf8 };
        let out = Out::new(sink(&memory), sink(&Memory::default()));
        print_summary(&out, outcome, review_ticket);
        out.flush();
        memory.text()
    }

    fn head(review_ticket: &str) -> String {
        format!("{RULE}\n추가 리뷰어 코드리뷰 결과 요약 [codex]\n리뷰 집계 티켓: {review_ticket}\n{RULE}\n")
    }

    /// 요약 바이트(Python `print_summary`, `test_print_summary_failure_shows_reason_line`) — 통과·반려·불명확·실패 넷과 리뷰 집계 티켓 없음 줄.
    #[test]
    fn summary_bytes_for_each_verdict() {
        assert_eq!(summary(&outcome(true, PASS), Some("T-1")), format!("{}\n[codex] 성공 → 통과\n  원문: raw.txt\n\n종합 판정: 통과\n{RULE}\n", head("T-1")));
        assert_eq!(
            summary(&outcome(true, REJECT_ONE), None),
            format!("{}\n[codex] 성공 → 반려 (must-fix 감지)\n  원문: raw.txt\n\n종합 판정: 비-통과 (must-fix 감지 — PM 검토 필요)\n{RULE}\n", head("(없음 — 집계 밖·라운드 기록 안 함)"))
        );
        assert!(summary(&outcome(true, "모를 글\n"), Some("T-1")).ends_with(&format!("\n종합 판정: 판정 불명확 (PM 확인 필요)\n{RULE}\n")));
        let failed = summary(&outcome(false, "첫 줄 사유\n둘째\n"), Some("T-1"));
        assert!(failed.contains("\n[codex] 실패\n") && failed.ends_with(&format!("\n  사유: 첫 줄 사유\n종합 판정: codex 실패\nFALLBACK_INTERNAL\n{RULE}\n")), "{failed}");
    }

    /// 추출 실패는 wire 첫 줄 대신 고정 사유 두 줄을 낸다.
    #[test]
    fn extraction_failure_says_its_own_reason() {
        let mut failed = outcome(false, "{\"type\": \"x\"}\n");
        failed.reply_extraction_failed = true;
        let text = summary(&failed, Some("T-1"));
        assert!(text.contains("  ⚠ 회신 추출 실패 — 하네스 wire 에서 최종 회신을 찾지 못했습니다(리뷰 미수신 처리 · 원문 파일 확인).\n"), "{text}");
        assert!(text.contains("  사유: 하네스 wire 에서 최종 회신 텍스트를 추출하지 못했습니다 (회신 이벤트 부재 · 비-문자열 회신 · 형식 붕괴) — 원문 파일에 wire 전문 보존.\n"));
        assert!(!text.contains("\"type\""));
    }

    /// Python `test_print_summary_surfaces_contamination`·`test_print_summary_unchanged_without_contamination` — 오염 진단은 판정 줄 바로 아래에
    /// 한 줄씩, 없으면 요약 바이트가 그대로다.
    #[test]
    fn contamination_lines_follow_the_verdict_line() {
        let clean = summary(&outcome(true, PASS), Some("T-1"));
        let mut dirty = outcome(true, PASS);
        dirty.contamination = pm_core::reviewer_result::detect_output_contamination("판정: 반려\n\n--- 이전 라운드 원문 ---\n판정: 통과\n");
        let text = summary(&dirty, Some("T-1"));
        let (head, tail) = text.split_once("  원문: raw.txt\n").unwrap();
        let warned: Vec<&str> = tail.lines().take_while(|line| line.starts_with("  ⚠ 회신 품질 의심(이번 판정 확정 불가): ")).collect();
        assert!(!warned.is_empty(), "{text}");
        let rest: String = tail.lines().skip(warned.len()).map(|line| format!("{line}\n")).collect();
        // 엇갈린 판정 줄은 종합 판정을 불명확으로 돌린다(그 밖 줄은 그대로).
        assert_eq!(format!("{head}  원문: raw.txt\n{rest}"), clean.replace("종합 판정: 통과", "종합 판정: 판정 불명확 (PM 확인 필요)"));
        assert!(!clean.contains("⚠"));
    }

    /// D10·Python `test_a_failing_refund_never_masks_the_original_pre_spawn_failure`·`test_a_failing_compensation_after_no_spawn_stays_loud_and_conservative`·
    /// `test_an_unexpected_refund_failure_stays_fatal_and_keeps_the_original_context` 를 바꿔 옮김 — 띄우기 앞 실패 뒤 환불 저장이 실패하면 환불 오류에
    /// 원래 실패를 원인 줄로 달고, 예약은 그대로(보수적으로 소진) 남는다.
    #[test]
    fn a_failing_refund_carries_the_original_failure() {
        let home = ReviewFlow::new("rcl-d10");
        home.seed_records(r#"{"wave": {"id": "g", "started": "s", "spent": 1}, "R-x": {"count": 1, "sequence": 1, "records": [{"id": "rid", "number": 1, "sequence": 1, "started_at": "s", "target_rev": null, "deadline": null}], "rounds": []}}"#);
        let blocker = PathBuf::from(format!("{}.tmp", home.record_path().display()));
        std::fs::create_dir_all(&blocker).unwrap();
        let reservation = Reservation { review_ticket: "R-x".into(), round_id: "rid".into(), sequence: 1, started_at: "s".into(), target_rev: None, session_budget_id: "g".into() };
        let original = EngineError::new("OS 오류", "raw 자리 실패");
        let (result, _err) = home.with_ctx(|ctx| refund_before_spawn(ctx, &ctx.home, Some(&reservation), "OS 오류", Some(&original)));
        std::fs::remove_dir(&blocker).unwrap();
        let Err(PmError::Engine(error)) = result else { panic!("엔진 오류여야 한다") };
        assert_eq!(error.causes.last().map(String::as_str), Some("OS 오류: raw 자리 실패"), "{:?}", error.lines());
        assert_eq!((home.count("R-x"), home.spent()), (1, 1), "환불이 저장되지 않아 예약이 남는다");
    }

    /// Python `test_three_harnesses_get_the_same_cwd_and_home` — 세 하네스 모두 작업 폴더는 diff 뿌리, HOME 은 부모 값 그대로다.
    #[test]
    fn three_harnesses_get_the_same_cwd_and_home() {
        let home = ReviewFlow::new("rcl-three");
        for (harness, model) in [("codex", "gpt-test"), ("claude", "opus"), ("opencode", "prov/m")] {
            home.conf(&format!("additional_reviewer.harness={harness}\nadditional_reviewer.model={model}\nadditional_reviewer.paths=x.py\n"));
            let ran = home.run(&AdditionalReviewArgs { no_review_ticket: true, ..base_args() }, vec![not_found()]);
            let spec = &ran.specs[0];
            assert_eq!(spec.argv[0], harness);
            assert_eq!(crate::paths::display(spec.cwd.as_deref().unwrap()), crate::paths::display(&home.slot()), "{harness}");
            assert_eq!(env_value(&spec.env, "HOME"), Some(crate::paths::display(&home.flow.tmp.join(crate::reviewer_command_tests::copy_flow::GIT_HOME))), "{harness}");
        }
    }
}
