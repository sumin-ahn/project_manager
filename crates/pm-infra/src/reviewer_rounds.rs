//! 추가 리뷰 라운드 조회(`--rounds-report`)와 처분 선언(`--resolve-review`) (Python `cli/reviewer_rounds.py`).
//!
//! 조회는 기록을 고치지 않는다. 처분은 라운드 예약과 같은 기록 잠금 안에서 확인하고 쓴다. Python 판과 다른 곳: 조회의 local.conf 읽기
//! 실패는 기본 예산 표시가 아니라 엔진 오류다(D12). 손상된 세션 예산 절과 count 불일치는 조회에서도 다시 세지 않고 엔진 오류다(D4~D6).
//! 처분 잠금 안 쓰기 직전에 Ctrl+C 깃발을 본다(10장).

use crate::clock::now_utc;
use crate::completion_check::review_ticket_pm_verified_problem;
use crate::ctx::Ctx;
use crate::paths::{board_root_at, display, home_at, resolve_lenient, resolve_pm_home_for_repo, PathError};
use crate::process::InterruptGuard;
use crate::review_rounds::{
    describe_pm_verified_resolution, load_round_records, ordered_round_outcomes, review_ticket_has_residual, review_ticket_residual_label,
    review_ticket_residual_must_fix, review_ticket_resolution, review_ticket_round_binding, round_record_lock, round_record_path,
    RESOLUTION_PM_VERIFIED,
};
use crate::reviewer_collect::interrupt_line;
use crate::reviewer_command::AdditionalReviewArgs;
use crate::reviewer_reservation::{review_ticket_entry, save_round_records, session_budget_state};
use crate::reviewer_target::session_budget;
use crate::stores::local_config;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::home::Home;
use pm_core::reviewer_budget::{
    reserved_review_ticket_error, resolve_review_dry_run_guidance, resolve_review_mode_guidance, resolve_review_no_residual_guidance,
    resolve_review_pm_verified_guidance, resolve_review_unknown_guidance, review_ticket_names,
};
use pm_pycompat::pyjson::{py_repr_value, py_truthy, JValue};
use std::path::Path;

/// 조회 표 첫 줄의 제목.
const REPORT_TITLE: &str = "추가 리뷰 라운드 기록";
const REPORT_LEGEND: &str = "범례: 판정 0=통과 · 1=비통과(반려·실패·불명확) · '미상'=판정이 무효했던 라운드";
const RESOLUTION_LEGEND: &str = "처분: 미처분=남은 must-fix 선언 없음(릴리즈 차단) · pm-verified=현재 티켓 fix의 기계 확인 완료 · 무대상=남은 지적 없음";
const UNKNOWN_FIELD: &str = "미상";
const NO_TIMESTAMP: &str = "시각 미상";
const NOT_STARTED: &str = "미시작";
/// 판정 rc 표기.
const VERDICT_LABELS: [(i128, &str); 2] = [(0, "통과"), (1, "비통과")];
const INTERRUPTED_BEFORE_DECLARATION: &str = "Ctrl+C 로 멈췄다: 처분 선언 전(기록 변경 0)";

fn int_field(value: Option<&JValue>) -> Option<i128> {
    value.and_then(JValue::as_int)
}

/// `_format_round_field` — 정수면 그 값, 아니면 "미상".
fn format_round_field(value: Option<&JValue>) -> String {
    int_field(value).map_or_else(|| UNKNOWN_FIELD.to_string(), |number| number.to_string())
}

/// `_format_round_verdict` — `0(통과)`·`1(비통과)`, 그 밖 정수는 그대로, 정수가 아니면 "미상".
fn format_round_verdict(value: Option<&JValue>) -> String {
    match int_field(value) {
        None => UNKNOWN_FIELD.to_string(),
        Some(number) => match VERDICT_LABELS.iter().find(|(code, _)| *code == number) {
            Some((_, label)) => format!("{number}({label})"),
            None => number.to_string(),
        },
    }
}

/// Python `outcome.get('ts') or '시각 미상'` 의 f-string 표시.
fn format_timestamp(value: Option<&JValue>) -> String {
    match value {
        Some(JValue::Str(text)) if !text.is_empty() => text.clone(),
        Some(other) if py_truthy(other) => py_repr_value(other),
        _ => NO_TIMESTAMP.to_string(),
    }
}

/// `_format_review_ticket_resolution` — `미처분`·`무대상`·처분 표기.
fn format_resolution(entry: &JValue) -> String {
    match review_ticket_resolution(entry) {
        Some(_) => describe_pm_verified_resolution().to_string(),
        None if review_ticket_has_residual(entry) => "미처분".to_string(),
        None => "무대상".to_string(),
    }
}

/// `render_rounds_report(round_records, record_path=, review_ticket=, session_budget=)` — 조회 표(사본에서 정규화한다).
pub fn render_rounds_report(records: &JValue, record_path: &Path, review_ticket: Option<&str>, budget: u64) -> Result<String, EngineError> {
    let mut snapshot = records.clone();
    let state = session_budget_state(&snapshot, record_path)?;
    let (spent, started) = state.map_or((0, None), |state| (state.spent, state.started));
    let mut lines = vec![
        format!("{REPORT_TITLE}: {}", display(record_path)),
        format!("세션 호출 예산: spent={spent} / 예산 {budget} · 시작 {}", started.as_deref().unwrap_or(NOT_STARTED)),
        REPORT_LEGEND.to_string(),
        RESOLUTION_LEGEND.to_string(),
    ];
    let pairs = match records {
        JValue::Obj(pairs) => pairs.as_slice(),
        _ => &[],
    };
    let names: Vec<String> = review_ticket_names(pairs).into_iter().filter(|name| review_ticket.is_none_or(|wanted| wanted == name)).collect();
    if names.is_empty() {
        lines.push(match review_ticket {
            Some(name) => format!("리뷰 집계 티켓 {name}: 기록 없음"),
            None => "기록된 리뷰 집계 티켓 없음".to_string(),
        });
        return Ok(lines.join("\n"));
    }
    for name in names {
        let entry = review_ticket_entry(&mut snapshot, &name, record_path)?.clone();
        let rounds = match entry.get("rounds") {
            Some(JValue::Arr(rows)) => rows.clone(),
            _ => Vec::new(),
        };
        lines.push(format!(
            "리뷰 집계 티켓 {name}: count={} · 산출 {}건 · 처분={}",
            int_field(entry.get("count")).unwrap_or_default(),
            rounds.len(),
            format_resolution(&entry)
        ));
        if rounds.is_empty() {
            lines.push("  (라운드 산출 기록 없음 — 산출 기록 이전의 호출)".to_string());
            continue;
        }
        for outcome in ordered_round_outcomes(&rounds) {
            lines.push(format!(
                "  #{} {} 판정={} must_fix={} suggestions={}",
                int_field(outcome.get("sequence")).map_or_else(|| UNKNOWN_FIELD.to_string(), |number| number.to_string()),
                format_timestamp(outcome.get("ts")),
                format_round_verdict(outcome.get("verdict")),
                format_round_field(outcome.get("must_fix")),
                format_round_field(outcome.get("suggestions"))
            ));
        }
    }
    Ok(lines.join("\n"))
}

/// `_print_rounds_report(home, review_ticket=)` — 소유 PM 홈 기록과 예산 설정으로 조회 표를 찍는다(종료 0).
pub fn print_rounds_report(ctx: &Ctx, home: &Home, review_ticket: Option<&str>) -> Result<Exit, PmError> {
    let conf = local_config(home).map_err(EngineError::from)?;
    let budget = session_budget(&conf)?;
    let records = load_round_records(home)?;
    let text = render_rounds_report(&records, &round_record_path(home), review_ticket, budget)?;
    for line in text.split('\n') {
        ctx.out.line(line);
    }
    Ok(Exit::Success)
}

/// 처분 선언이 무시하는 플래그(`--review-ticket`, `--no-review-ticket`, `--rounds-report`, `--reset-session-budget` 차례).
fn resolve_review_ignored_flags(args: &AdditionalReviewArgs) -> String {
    [
        ("--review-ticket", args.review_ticket.as_deref().is_some_and(|name| !name.is_empty())),
        ("--no-review-ticket", args.no_review_ticket),
        ("--rounds-report", args.rounds_report),
        ("--reset-session-budget", args.reset_session_budget),
    ]
    .iter()
    .filter(|(_, given)| *given)
    .map(|(flag, _)| *flag)
    .collect::<Vec<_>>()
    .join(", ")
}

/// 소유 PM 홈 해소 실패 — Python 이 잡지 않는 자리라 모두 엔진 오류다.
fn path_error(error: PathError) -> PmError {
    match error {
        PathError::Engine(error) => error.into(),
        PathError::PmHome(inner) => EngineError::new("PmHomeResolutionError", inner.0).into(),
        PathError::TargetRepo(inner) => EngineError::new("TargetRepoResolutionError", inner.0).into(),
    }
}

/// 잠금 안 처분 판정의 끝.
enum Declaration {
    Refused(String),
    Interrupted,
    Declared { previous: bool, residual_label: String },
}

/// `_resolve_review_command(home, args)` — 리뷰 집계 티켓 처분을 기록에 선언한다(종료 0 = 기록됨). 거절은 모두 기록 변경 전이다.
pub fn resolve_review(ctx: &Ctx, args: &AdditionalReviewArgs, interrupt: Option<&InterruptGuard>) -> Result<Exit, PmError> {
    let out = ctx.out;
    let review_ticket = args.resolve_review.as_deref().unwrap_or_default();
    if let Some(refusal) = reserved_review_ticket_error(Some(review_ticket), "--resolve-review") {
        out.err_line(&refusal);
        return Ok(Exit::Rejected);
    }
    if !args.pm_verified {
        out.err_line(&resolve_review_mode_guidance(review_ticket));
        return Ok(Exit::Rejected);
    }
    if args.dry_run {
        out.err_line(&resolve_review_dry_run_guidance(review_ticket));
        return Ok(Exit::Rejected);
    }
    let ignored = resolve_review_ignored_flags(args);
    if !ignored.is_empty() {
        out.err_line(&format!("경고: --resolve-review 는 라운드 기록 전용이라 다음 플래그를 무시합니다: {ignored}."));
    }
    let engine_repo = resolve_lenient(&ctx.home.root)?;
    let owner = resolve_pm_home_for_repo(&engine_repo).map_err(path_error)?;
    let home = home_at(&engine_repo, Some(&owner), Some(&board_root_at(&owner)?))?;
    let path = round_record_path(&home);
    let review_ctx = Ctx { home: home.clone(), ..*ctx };
    let declaration = round_record_lock(&home, || {
        let mut records = load_round_records(&home)?;
        if records.get(review_ticket).is_none() {
            return Ok(Declaration::Refused(resolve_review_unknown_guidance(review_ticket, &display(&path))));
        }
        let entry = review_ticket_entry(&mut records, review_ticket, &path)?.clone();
        if !review_ticket_has_residual(&entry) {
            return Ok(Declaration::Refused(resolve_review_no_residual_guidance(review_ticket, &review_ticket_residual_label(&entry))));
        }
        if let Some(detail) = review_ticket_pm_verified_problem(&review_ctx, review_ticket, &entry)? {
            return Ok(Declaration::Refused(resolve_review_pm_verified_guidance(review_ticket, &detail)));
        }
        if interrupt.is_some_and(InterruptGuard::interrupted) {
            return Ok(Declaration::Interrupted);
        }
        let residual_label = review_ticket_residual_label(&entry);
        let previous = review_ticket_resolution(&entry).is_some();
        let binding = review_ticket_round_binding(&entry);
        let rounds = i128::try_from(binding.rounds).map_err(|_| EngineError::new("OverflowError", "라운드 산출 수가 너무 크다"))?;
        let declared = JValue::Obj(vec![
            ("kind".into(), JValue::Str(RESOLUTION_PM_VERIFIED.into())),
            ("ts".into(), JValue::Str(now_utc(ctx.clock))),
            ("must_fix".into(), review_ticket_residual_must_fix(&entry).map_or(JValue::Null, JValue::Int)),
            ("round_sequence".into(), binding.round_sequence.map_or(JValue::Null, JValue::Int)),
            ("rounds".into(), JValue::Int(rounds)),
        ]);
        let target = review_ticket_entry(&mut records, review_ticket, &path)?;
        if let JValue::Obj(fields) = target {
            if let Some(slot) = fields.iter_mut().find(|(name, _)| name == "resolution") {
                slot.1 = declared;
            }
        }
        save_round_records(ctx, &home, &records)?;
        Ok(Declaration::Declared { previous, residual_label })
    })?;
    match declaration {
        Declaration::Refused(text) => {
            out.err_line(&text);
            Ok(Exit::Rejected)
        }
        Declaration::Interrupted => {
            interrupt_line(out, INTERRUPTED_BEFORE_DECLARATION);
            Ok(Exit::Interrupted)
        }
        Declaration::Declared { previous, residual_label } => {
            let described = describe_pm_verified_resolution();
            if previous {
                out.err_line(&format!("이전 처분 선언을 교체합니다: {described}"));
            }
            out.line(&format!("리뷰 집계 티켓 처분 선언: {review_ticket} · 남은 must_fix {residual_label} · {described}"));
            out.line(&format!("  · 기록 파일: {}", display(&path)));
            Ok(Exit::Success)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_pycompat::pyjson::loads;

    fn report(text: &str, review_ticket: Option<&str>) -> String {
        render_rounds_report(&loads(text).unwrap(), Path::new("rec.json"), review_ticket, 24).unwrap()
    }

    /// Python `test_rounds_report_numbers_rounds_by_reservation_sequence`·`test_render_rounds_report_marks_unknown_fields_and_is_read_only`(미상 칸) —
    /// 산출은 예약 순번 차례(완료 차례가 아니다), 순번 없는 옛 산출은 앞. 조회는 기록을 고치지 않는다(사본 정규화).
    #[test]
    fn rounds_report_numbers_rounds_by_reservation_sequence() {
        let text = r#"{"T-1": {"count": 0, "rounds": [{"ts": "B", "sequence": 2, "verdict": 0, "must_fix": 0}, {"ts": "A", "sequence": 1, "verdict": 1, "must_fix": 3}, {"ts": "L", "verdict": 1}]}}"#;
        let data = loads(text).unwrap();
        let shown = render_rounds_report(&data, Path::new("rec.json"), None, 24).unwrap();
        assert_eq!(data, loads(text).unwrap(), "기록 값을 고치지 않는다");
        assert_eq!(
            shown,
            "추가 리뷰 라운드 기록: rec.json\n세션 호출 예산: spent=0 / 예산 24 · 시작 미시작\n범례: 판정 0=통과 · 1=비통과(반려·실패·불명확) · '미상'=판정이 무효했던 라운드\n\
             처분: 미처분=남은 must-fix 선언 없음(릴리즈 차단) · pm-verified=현재 티켓 fix의 기계 확인 완료 · 무대상=남은 지적 없음\n\
             리뷰 집계 티켓 T-1: count=0 · 산출 3건 · 처분=무대상\n  #미상 L 판정=1(비통과) must_fix=미상 suggestions=미상\n\
             #1 A 판정=1(비통과) must_fix=3 suggestions=미상\n  #2 B 판정=0(통과) must_fix=0 suggestions=미상"
                .replace("\n#1", "\n  #1")
        );
    }

    /// Python `test_unfinished_round_record_is_counted_separately` — 산출 없는 예약은 count 에만 들고 산출 줄은 "산출 기록 없음" 이다.
    #[test]
    fn unfinished_round_record_is_counted_separately() {
        let shown = report(r#"{"T-2": {"count": 1, "records": [{"id": "a", "sequence": 1}]}, "wave": {"id": "g", "started": "S", "spent": 1}}"#, Some("T-2"));
        assert!(shown.contains("세션 호출 예산: spent=1 / 예산 24 · 시작 S"), "{shown}");
        assert!(shown.ends_with("리뷰 집계 티켓 T-2: count=1 · 산출 0건 · 처분=무대상\n  (라운드 산출 기록 없음 — 산출 기록 이전의 호출)"), "{shown}");
        assert!(report("{}", Some("T-9")).ends_with("리뷰 집계 티켓 T-9: 기록 없음"));
        assert!(report("{}", None).ends_with("기록된 리뷰 집계 티켓 없음"));
    }

    /// 처분 열 — 남은 must-fix 가 있으면 미처분, 선언이 있으면 처분 표기. 판정 표기 셋, 시각이 없는 산출.
    #[test]
    fn resolution_and_field_labels() {
        let shown = report(r#"{"T-3": {"count": 0, "rounds": [{"sequence": 1, "verdict": 7, "must_fix": 2, "suggestions": true}]}}"#, None);
        assert!(shown.ends_with("처분=미처분\n  #1 시각 미상 판정=7 must_fix=2 suggestions=미상"), "{shown}");
        let declared = report(
            r#"{"T-4": {"count": 0, "resolution": {"kind": "pm-verified", "round_sequence": 1, "rounds": 1}, "rounds": [{"sequence": 1, "verdict": 1, "must_fix": 1}]}}"#,
            None,
        );
        assert!(declared.contains("처분=pm-verified(PM 기계 확인 해소·reviewer 재투입 없음)"), "{declared}");
    }

    /// 조회도 손상된 세션 예산 절(D4)과 count 불일치(D6)를 엔진 오류로 끝낸다.
    #[test]
    fn report_refuses_damaged_records() {
        let damaged = loads(r#"{"wave": {"count": 1}}"#).unwrap();
        assert!(render_rounds_report(&damaged, Path::new("r"), None, 24).is_err());
        let excess = loads(r#"{"T-1": {"count": 3, "records": []}}"#).unwrap();
        assert!(render_rounds_report(&excess, Path::new("r"), None, 24).unwrap_err().detail.contains("count=3 이 예약 행 수 0 과 다르다"));
    }

    /// 남은 지적 없음 안내는 Python `review_ticket_residual_label` 의 이름표(`N건`)를 싣는다(앞 티켓 R4-02 결함 재현, 두 판 대조
    /// `resolve 남은 지적 없음` 사례의 Python 출력 첫 줄).
    #[test]
    fn no_residual_refusal_names_the_residual_with_its_unit() {
        let entry = loads(r#"{"count": 1, "rounds": [{"sequence": 1, "verdict": 0, "must_fix": 0}]}"#).unwrap();
        let shown = resolve_review_no_residual_guidance("R-p", &review_ticket_residual_label(&entry));
        assert!(shown.starts_with("오류: 리뷰 집계 티켓 R-p 에는 처분할 남은 must-fix 가 없습니다 (최종 라운드 must_fix=0건).\n"), "{shown}");
    }
}
