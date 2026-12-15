//! 추가 리뷰어 라운드 예약과 환불 (Python `app/reviewer_reservation.py` 와 R4-02 가 넘긴 예산 값 묶음): 리뷰 집계 티켓 유도, 세션 호출
//! 예산 절 읽기·쓰기, 항목 정규화와 count 확인, 라운드 산출, 기록 저장과 남은 must-fix 표식, 예약·환불.
//!
//! 예약은 기록 잠금 하나 안에서 마무리 조건 → 미완 상한 → 세션 예산 → Ctrl+C 확인 → 예약 차례로 한다. 환불은 자식이 없었던 실행에만,
//! 예약 때와 같은 세대의 세션 예산만 되돌린다. Python 판과 다른 곳: 세션 예산 절의 옛 항목·손상, `id` 없음, `started` 손상, count 와
//! 예약 행 수의 불일치는 다시 세거나 기본값으로 바꾸지 않고 첫 기록 쓰기 앞에서 엔진 오류다(D4~D6. 옛 기록은 9단계 다리가 옮긴다).
//! 예약·환불의 잠금·쓰기 실패는 안내 글이나 경고로 바꾸지 않고 엔진 오류다(D10·D11). diff 대상 저장소의 옛 기록 자리 승계는 옮기지
//! 않았다(C1, D7). 예약 소유권 객체(`_PreSpawnReservation`)는 옮기지 않았다(C4): 환불 자리는 결과 갈래마다 하나다.

use crate::clock::{now_utc, Clock};
use crate::completion_check::unresolved_must_fix_data;
use crate::ctx::Ctx;
use crate::out::Out;
use crate::paths::display;
use crate::process::InterruptGuard;
use crate::random::uuid4_hex;
use crate::release::write_release_must_fix_marker;
use crate::review_rounds::{
    review_ticket_entry_corruption,
    append_round_outcome, convergence_refusal, convergence_round_usage, load_round_records, normalize_review_ticket_entry,
    record_int, recorded_must_fix_series, refund_round, reserve_round, round_record_lock, round_record_path, write_records,
};
use crate::reviewer_run::ReviewOutcome;
use crate::reviewer_target::{incomplete_round_limit, review_rounds_max, session_budget};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::review::jrepr;
use pm_core::reviewer_budget::{
    approval_notes, convergence_guidance, determine_exit_code, must_fix_count, reserved_review_ticket_error, review_ticket_derived_notice,
    review_ticket_opt_out_conflict_guidance, round_limit_guidance, python_type_name, session_budget_corruption_note, session_budget_guidance, RoundOutcomeInput,
    RESERVED_RECORD_KEYS, REVIEW_ROUNDS_MAX_KEY, SESSION_BUDGET_SECTION_KEY, UNACCOUNTED_OPT_OUT_NOTICE,
};
use pm_core::reviewer_result::conf_default_int;
use pm_pycompat::pyjson::{py_truthy, JValue};
use std::path::Path;

/// `--reset-session-budget` 을 리뷰 집계 티켓 없이 준 실행의 경고.
pub const RESET_WITHOUT_REVIEW_TICKET_WARNING: &str =
    "경고: --reset-session-budget 은 --review-ticket 과 함께 써야 합니다 (리뷰 집계 티켓 단위 기록) — 무시.";
/// 예약 때와 세대가 다른 세션 예산을 환불하지 않을 때의 경고.
const SESSION_BUDGET_GENERATION_WARNING: &str =
    "경고: 예약 시점 세션 호출 예산이 이미 리셋돼 세션 호출 예산은 환불하지 않았습니다 (라운드 count 만 환불).";
/// 남은 must-fix 표식이 기록 폴더에서 찾는 라이브 시험 기록 이름.
const LIVE_TEST_RECORD_NAME: &str = "live-test.json";
/// 기록 형식 오류의 종류 이름.
const FORMAT_ERROR_KIND: &str = "ValueError";
/// 예약 잠금 안 확인 자리의 Ctrl+C 글.
const INTERRUPTED_BEFORE_RESERVATION: &str = "Ctrl+C 로 멈췄다: 라운드 예약 전(리뷰어 호출 0, 기록 변경 0)";

/// 예약 하나 — 마감·환불이 예약 때의 값을 쓴다(마감 때 행을 다시 찾지 않는다).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reservation {
    pub review_ticket: String,
    pub round_id: String,
    pub sequence: i64,
    pub started_at: String,
    pub target_rev: Option<String>,
    pub session_budget_id: String,
}

/// 예약 판정.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BudgetDecision {
    /// 명시 opt-out — 집계 밖.
    Unaccounted,
    Reserved(Reservation),
    /// 상한·예산 거절. 안내를 이미 썼다(종료 4).
    Refused,
    /// 잠금 안 확인 자리에서 깃발을 봤다. 아무것도 쓰지 않았고 Ctrl+C 글을 이미 썼다.
    Interrupted,
}

/// 리뷰 집계 티켓 유도 결과.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DerivedReviewTicket {
    pub review_ticket: Option<String>,
    pub notice: Option<String>,
}

/// `_derive_review_ticket_from_ticket(args)` — 실행면에서만 `--ticket` 으로 리뷰 집계 티켓을 유도한다(명시 값이 이긴다). 조회·처분면은
/// 유도하지 않는다. 실행면에서 `--review-ticket` 과 `--no-review-ticket` 을 함께 주면 거절 글이다. 유도한 이름도 예약 키 검사를 지난다.
pub fn derive_review_ticket(
    review_ticket: Option<&str>,
    ticket: Option<&str>,
    no_review_ticket: bool,
    dry_run: bool,
    record_surface: bool,
) -> Result<DerivedReviewTicket, String> {
    let explicit = DerivedReviewTicket { review_ticket: review_ticket.map(str::to_string), notice: None };
    if record_surface {
        return Ok(explicit);
    }
    if let (Some(name), true) = (review_ticket, no_review_ticket) {
        return Err(review_ticket_opt_out_conflict_guidance(name));
    }
    let Some(ticket) = ticket.filter(|_| review_ticket.is_none() && !no_review_ticket) else { return Ok(explicit) };
    if let Some(refusal) = reserved_review_ticket_error(Some(ticket), "--ticket") {
        return Err(refusal);
    }
    Ok(DerivedReviewTicket { review_ticket: Some(ticket.to_string()), notice: Some(review_ticket_derived_notice(ticket, dry_run)) })
}

/// 세션 호출 예산 절 `{id, started, spent}`. `id` 는 세대 — 리셋이 새 id 를 내고 환불은 같은 세대에만 한다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionBudget {
    pub id: String,
    pub started: Option<String>,
    pub spent: i64,
}

fn format_error(record_path: &Path, detail: impl std::fmt::Display) -> EngineError {
    EngineError::new(FORMAT_ERROR_KIND, format!("리뷰 라운드 기록 형식 오류: {} {detail}", display(record_path)))
}

fn budget_corruption(record_path: &Path, note: impl std::fmt::Display) -> EngineError {
    format_error(record_path, format!("{SESSION_BUDGET_SECTION_KEY} — {note}"))
}

/// 최상위 객체의 한 칸.
fn top_value<'a>(records: &'a JValue, key: &str) -> Option<&'a JValue> {
    match records {
        JValue::Obj(pairs) => pairs.iter().find(|(name, _)| name == key).map(|(_, value)| value),
        _ => None,
    }
}

/// `_session_budget_state` — 세션 예산 절을 읽는다. 절이 없거나 `null` 이면 None(첫 실행). 옛 리뷰 집계 티켓 항목, 객체 아님, `spent`
/// 음수·정수 아님, `id` 없음·빈 글·글 아님, `started` 손상은 다시 세지 않고 엔진 오류다(D4·D5, 설계 6.2절).
pub fn session_budget_state(records: &JValue, record_path: &Path) -> Result<Option<SessionBudget>, EngineError> {
    let raw = top_value(records, SESSION_BUDGET_SECTION_KEY);
    if let Some(note) = session_budget_corruption_note(raw) {
        return Err(budget_corruption(record_path, note));
    }
    let Some(section @ JValue::Obj(_)) = raw else { return Ok(None) };
    let spent = record_int(section.get("spent"), &format!("{SESSION_BUDGET_SECTION_KEY}.spent"))?;
    let id = match section.get("id") {
        None | Some(JValue::Null) => return Err(budget_corruption(record_path, format!("`{SESSION_BUDGET_SECTION_KEY}.id` 없음"))),
        Some(JValue::Str(id)) if !id.is_empty() => id.clone(),
        Some(other) => return Err(budget_corruption(record_path, format!("`{SESSION_BUDGET_SECTION_KEY}.id` 값 손상({})", jrepr(other)))),
    };
    let started = match section.get("started") {
        None | Some(JValue::Null) => None,
        Some(JValue::Str(started)) if !started.is_empty() => Some(started.clone()),
        Some(other) => {
            return Err(budget_corruption(record_path, format!("`{SESSION_BUDGET_SECTION_KEY}.started` 값 손상({})", jrepr(other))));
        }
    };
    Ok(Some(SessionBudget { id, started, spent }))
}

/// `_new_session_budget_id` + `_reset_session_budget` — 새 세대(시작 없음, 소비 0).
pub fn new_session_budget() -> Result<SessionBudget, EngineError> {
    Ok(SessionBudget { id: uuid4_hex()?, started: None, spent: 0 })
}

/// 세션 예산 절을 기록에 넣는다(`{"id", "started", "spent"}` 차례, 이미 있으면 그 자리).
pub fn put_session_budget(records: &mut JValue, state: &SessionBudget) {
    let section = JValue::Obj(vec![
        ("id".into(), JValue::Str(state.id.clone())),
        ("started".into(), state.started.clone().map_or(JValue::Null, JValue::Str)),
        ("spent".into(), JValue::Int(state.spent.into())),
    ]);
    if let JValue::Obj(pairs) = records {
        match pairs.iter_mut().find(|(name, _)| name == SESSION_BUDGET_SECTION_KEY) {
            Some(slot) => slot.1 = section,
            None => pairs.push((SESSION_BUDGET_SECTION_KEY.to_string(), section)),
        }
    }
}

/// `_spend_session_budget_round` — 실 호출 하나를 쓴다. 첫 호출이 시작 시각을 찍는다.
pub fn spend_session_budget_round(state: &mut SessionBudget, clock: &dyn Clock) {
    if state.started.is_none() {
        state.started = Some(now_utc(clock));
    }
    state.spent = state.spent.max(0).saturating_add(1);
}

/// `_refund_session_budget_round` — 예약과 같은 세대만 하나 되돌린다. 소비가 0 이 되면 시작 시각도 지운다.
pub fn refund_session_budget_round(state: &mut SessionBudget, session_budget_id: &str) -> bool {
    if state.id != session_budget_id {
        return false;
    }
    state.spent = (state.spent - 1).max(0);
    if state.spent == 0 {
        state.started = None;
    }
    true
}

/// 예약 행 수(객체 행만).
fn reservation_rows(entry: &JValue) -> usize {
    match entry.get("records") {
        Some(JValue::Arr(rows)) => rows.iter().filter(|row| matches!(row, JValue::Obj(_))).count(),
        _ => 0,
    }
}

/// `_review_ticket_entry` — 항목 값이 객체가 아니거나(글·null·배열·수) 안쪽이 손상이면(`review_ticket_entry_corruption`) 빈 값으로
/// 바꾸지 않고 형식 오류다(D19, Python 은 빈 값으로 읽는다). 키가 없을 때만 빈 항목으로 시작한다. 그 뒤 R4-03 정규화를 거쳐 count 가 예약 행 수와 같은지 본다. 다르면 다시 세지 않고
/// 엔진 오류다(D6).
pub fn review_ticket_entry<'a>(records: &'a mut JValue, review_ticket: &str, record_path: &Path) -> Result<&'a mut JValue, EngineError> {
    // 예약 키 거절(정규화의 몫)이 먼저다.
    let reserved = RESERVED_RECORD_KEYS.contains(&review_ticket);
    if let Some(raw) = top_value(records, review_ticket).filter(|raw| !reserved && !matches!(raw, JValue::Obj(_))) {
        return Err(format_error(record_path, format!("{review_ticket} — 리뷰 집계 티켓 항목 형식 오류({})", python_type_name(raw))));
    }
    // 항목 안쪽 손상(`rounds` 가 배열 아님·객체 아닌 행, `resolution` 이 객체 아님)도 정규화로 지우지 않는다. 판정은 릴리즈 경로와 같은
    // R4-03 함수다(null 칸은 없음과 같다).
    if let Some(note) = top_value(records, review_ticket).filter(|_| !reserved).and_then(review_ticket_entry_corruption) {
        return Err(format_error(record_path, format!("{review_ticket} — {note}")));
    }
    let entry = normalize_review_ticket_entry(records, review_ticket, &RESERVED_RECORD_KEYS)?;
    let count = record_int(entry.get("count"), "count")?;
    let rows = reservation_rows(entry);
    if usize::try_from(count).ok() != Some(rows) {
        return Err(format_error(record_path, format!("{review_ticket} — count={count} 이 예약 행 수 {rows} 과 다르다")));
    }
    Ok(entry)
}

/// 리뷰 집계 티켓 하나의 (전체, 판정, 미완) 호출 수.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoundCounts {
    pub total: i64,
    pub verdicts: i64,
    pub incomplete: i64,
}

/// `_round_counts` — 전체는 count, 판정은 `verdict` 가 참인 예약 행 수, 미완은 그 차(진행 중 예약도 미완이다). count 확인을 지난
/// 항목만 받는다.
pub fn round_counts(entry: &JValue) -> Result<RoundCounts, EngineError> {
    let total = record_int(entry.get("count"), "count")?;
    let verdicts = match entry.get("records") {
        Some(JValue::Arr(rows)) => rows.iter().filter(|row| row.get("verdict").is_some_and(py_truthy)).count(),
        _ => 0,
    };
    let verdicts = i64::try_from(verdicts).map_err(|_| EngineError::new("OverflowError", "판정 예약 행 수가 너무 크다"))?;
    Ok(RoundCounts { total, verdicts, incomplete: (total - verdicts).max(0) })
}

/// 산출 셈이 읽는 결과 칸.
fn outcome_input(outcome: &ReviewOutcome) -> RoundOutcomeInput<'_> {
    RoundOutcomeInput {
        ok: outcome.ok,
        contaminated: outcome.contamination.contaminated(),
        verdict: Some(outcome.verdict),
        answer: Some(outcome.answer.as_str()),
    }
}

/// 판정 종료 코드(0 통과, 1 그 밖).
fn verdict_code(outcome: &ReviewOutcome) -> i128 {
    i128::from(determine_exit_code(outcome.failed(), outcome.any_must_fix(), outcome.all_pass()).code())
}

/// `_round_outcome(result, record=)` — 라운드 산출 `{ts, id, sequence, started_at, target_rev, verdict, must_fix, suggestions}`. 예약
/// 값은 예약 때의 것이다.
pub fn round_outcome(outcome: &ReviewOutcome, reservation: &Reservation, clock: &dyn Clock) -> Result<JValue, EngineError> {
    let must_fix = match must_fix_count(&outcome_input(outcome)) {
        Some(count) => JValue::Int(i128::try_from(count).map_err(|_| EngineError::new("OverflowError", "must-fix 수가 너무 크다"))?),
        None => JValue::Null,
    };
    Ok(JValue::Obj(vec![
        ("ts".into(), JValue::Str(now_utc(clock))),
        ("id".into(), JValue::Str(reservation.round_id.clone())),
        ("sequence".into(), JValue::Int(reservation.sequence.into())),
        ("started_at".into(), JValue::Str(reservation.started_at.clone())),
        ("target_rev".into(), reservation.target_rev.clone().map_or(JValue::Null, JValue::Str)),
        ("verdict".into(), JValue::Int(verdict_code(outcome))),
        ("must_fix".into(), must_fix),
        ("suggestions".into(), JValue::Null),
    ]))
}

/// 마감 — 예약 행에 `finished_at`·`verdict`·must-fix 항목을 적고(행이 없어도) 산출을 더한다. 잠금 안, 저장은 부르는 쪽.
pub(crate) fn finish_reserved_round(
    records: &mut JValue,
    record_path: &Path,
    reservation: &Reservation,
    outcome: &ReviewOutcome,
    produced: JValue,
    clock: &dyn Clock,
) -> Result<(), EngineError> {
    let input = outcome_input(outcome);
    let has_verdict = pm_core::reviewer_budget::round_has_verdict(&input);
    let items = pm_core::reviewer_budget::round_must_fix_items(&input);
    let entry = review_ticket_entry(records, &reservation.review_ticket, record_path)?;
    if let JValue::Obj(fields) = &mut *entry {
        if let Some((_, JValue::Arr(rows))) = fields.iter_mut().find(|(name, _)| name == "records") {
            if let Some(JValue::Obj(row)) = rows.iter_mut().find(|row| row.get("id").and_then(JValue::as_str) == Some(reservation.round_id.as_str())) {
                set(row, "finished_at", JValue::Str(now_utc(clock)));
                set(row, "verdict", JValue::Bool(has_verdict));
                if let Some(items) = items {
                    set(row, "must_fix_items", JValue::Arr(items.into_iter().map(JValue::Str).collect()));
                }
            }
        }
    }
    append_round_outcome(entry, produced)
}

/// 객체 칸 넣기(있으면 그 자리, Python dict 대입).
fn set(pairs: &mut Vec<(String, JValue)>, key: &str, value: JValue) {
    match pairs.iter_mut().find(|(name, _)| name == key) {
        Some(slot) => slot.1 = value,
        None => pairs.push((key.to_string(), value)),
    }
}

/// `_save_round_records` — 기록과 남은 must-fix 표식을 거짓 `clear` 가 남지 않는 차례로 쓴다: 남은 지적이 있으면 `blocked` 를 먼저,
/// 없으면 기록 뒤에 `clear`. 판정이 실패하면 `blocked` 를 쓴 뒤 그 오류로 끝난다(D16). 기록 잠금을 쥔 쪽이 부른다.
pub fn save_round_records(ctx: &Ctx, home: &Home, records: &JValue) -> Result<(), PmError> {
    let path = round_record_path(home);
    let flag = path.with_file_name(LIVE_TEST_RECORD_NAME);
    let review_ctx = Ctx { home: home.clone(), ..*ctx };
    let empty = Vec::new();
    let pairs = match records {
        JValue::Obj(pairs) => pairs,
        _ => &empty,
    };
    let problems = match unresolved_must_fix_data(&review_ctx, pairs) {
        Ok(problems) => problems,
        Err(judgment) => {
            write_release_must_fix_marker(&flag, true).map_err(EngineError::from)?;
            return Err(judgment.into());
        }
    };
    if !problems.is_empty() {
        write_release_must_fix_marker(&flag, true).map_err(EngineError::from)?;
    }
    write_records(&path, records).map_err(EngineError::from)?;
    if problems.is_empty() {
        write_release_must_fix_marker(&flag, false).map_err(EngineError::from)?;
    }
    Ok(())
}

/// 예약 판정의 입력.
pub struct BudgetRequest<'a> {
    pub review_ticket: Option<&'a str>,
    pub reset_session_budget: bool,
    pub conf: &'a [(String, String)],
    pub wall_timeout_sec: Option<i64>,
    pub target_rev: Option<&'a str>,
    pub interrupt: Option<&'a InterruptGuard>,
}

/// must-fix 추이(예약 차례)를 안내 글의 꼴로. 음수나 u64 밖 값은 기록 형식 오류다.
fn must_fix_series(entry: &JValue, record_path: &Path, review_ticket: &str) -> Result<Vec<Option<u64>>, EngineError> {
    if let Some(JValue::Arr(rows)) = entry.get("rounds") {
        for (index, row) in rows.iter().enumerate() {
            if let Some(value) = row.get("must_fix").and_then(JValue::as_int) {
                if u64::try_from(value).is_err() {
                    return Err(format_error(record_path, format!("{review_ticket} rounds[{index}].must_fix")));
                }
            }
        }
    }
    Ok(recorded_must_fix_series(entry).into_iter().map(|value| value.and_then(|count| u64::try_from(count).ok())).collect())
}

fn to_u64(value: i64) -> u64 {
    u64::try_from(value.max(0)).unwrap_or_default()
}

fn usize_limit(value: u64) -> Result<usize, EngineError> {
    usize::try_from(value).map_err(|_| EngineError::new("OverflowError", format!("{REVIEW_ROUNDS_MAX_KEY} 값이 너무 크다: {value}")))
}

/// `_reserve_round_budget` — 라운드 상한과 세션 예산을 한 잠금 안에서 확인하고 이번 호출을 예약한다(설계 6.1절). 리뷰 집계 티켓이
/// 없으면(명시 opt-out) 집계 밖 고지 뒤 `Unaccounted`.
pub fn reserve_round_budget(ctx: &Ctx, home: &Home, req: &BudgetRequest) -> Result<BudgetDecision, PmError> {
    let out = ctx.out;
    let Some(review_ticket) = req.review_ticket else {
        if req.reset_session_budget {
            out.err_line(RESET_WITHOUT_REVIEW_TICKET_WARNING);
        }
        out.err_line(UNACCOUNTED_OPT_OUT_NOTICE);
        return Ok(BudgetDecision::Unaccounted);
    };
    let incomplete_limit = incomplete_round_limit(req.conf)?;
    let budget = session_budget(req.conf)?;
    let rounds_max = review_rounds_max(req.conf)?;
    let rounds_max_default = conf_default_int(REVIEW_ROUNDS_MAX_KEY)?;
    let path = round_record_path(home);
    let shown = display(&path);
    round_record_lock(home, || {
        let mut records = load_round_records(home)?;
        review_ticket_entry(&mut records, review_ticket, &path)?;
        let mut state = match session_budget_state(&records, &path)? {
            Some(state) => state,
            None => new_session_budget()?,
        };
        // 읽기와 손상 판정 바로 뒤의 Ctrl+C 확인 — 아무것도 쓰지 않는다(승인 저장도, 거절 갈래도).
        if req.interrupt.is_some_and(InterruptGuard::interrupted) {
            out.err_line(&EngineError::new("KeyboardInterrupt", INTERRUPTED_BEFORE_RESERVATION).lines().join("\n"));
            return Ok(BudgetDecision::Interrupted);
        }
        let approved = req.reset_session_budget;
        if approved {
            state = new_session_budget()?;
        }
        let entry = top_value(&records, review_ticket).cloned().unwrap_or(JValue::Null);
        let save_approval = |records: &mut JValue, state: &SessionBudget| -> Result<(), PmError> {
            if approved {
                put_session_budget(records, state);
                save_round_records(ctx, home, records)?;
            }
            for note in approval_notes(approved, budget, false) {
                out.err_line(&note);
            }
            Ok(())
        };
        // 1. 마무리 조건.
        if let Some(kind) = convergence_refusal(&entry, usize_limit(rounds_max)?, req.wall_timeout_sec, ctx.clock)? {
            save_approval(&mut records, &state)?;
            let series = must_fix_series(&entry, &path, review_ticket)?;
            let (completed, inflight) = convergence_round_usage(&entry, req.wall_timeout_sec, ctx.clock)?;
            out.err_line(&convergence_guidance(
                review_ticket,
                kind,
                (completed + inflight) as u64,
                completed as u64,
                inflight as u64,
                rounds_max,
                &series,
                rounds_max_default,
                &shown,
            ));
            return Ok(BudgetDecision::Refused);
        }
        // 2. 미완 상한.
        let counts = round_counts(&entry)?;
        if to_u64(counts.incomplete) >= incomplete_limit {
            save_approval(&mut records, &state)?;
            out.err_line(&round_limit_guidance(
                review_ticket,
                to_u64(counts.total),
                to_u64(counts.verdicts),
                to_u64(counts.incomplete),
                incomplete_limit,
                &shown,
                to_u64(counts.total),
            ));
            return Ok(BudgetDecision::Refused);
        }
        // 3. 세션 예산.
        if to_u64(state.spent) >= budget {
            save_approval(&mut records, &state)?;
            out.err_line(&session_budget_guidance(review_ticket, to_u64(state.spent), budget, state.started.as_deref(), &shown));
            return Ok(BudgetDecision::Refused);
        }
        for note in approval_notes(approved, budget, true) {
            out.err_line(&note);
        }
        let round_id = uuid4_hex()?;
        let entry = review_ticket_entry(&mut records, review_ticket, &path)?;
        let record = reserve_round(entry, &round_id, req.wall_timeout_sec, req.target_rev, ctx.clock)?;
        spend_session_budget_round(&mut state, ctx.clock);
        put_session_budget(&mut records, &state);
        save_round_records(ctx, home, &records)?;
        Ok(BudgetDecision::Reserved(Reservation {
            review_ticket: review_ticket.to_string(),
            round_id,
            sequence: record_int(record.get("sequence"), "sequence")?,
            started_at: record.get("started_at").and_then(JValue::as_str).unwrap_or_default().to_string(),
            target_rev: record.get("target_rev").and_then(JValue::as_str).map(str::to_string),
            session_budget_id: state.id,
        }))
    })
}

/// `_refund_reserved_round` — 예약 하나를 count·세션 예산에서 같은 조건으로 되돌린다(잠금 안, 저장은 부르는 쪽). 예약 행이 이미
/// 없으면 아무것도 하지 않고 거짓. 세션 예산은 예약 때와 같은 세대만 되돌린다(아니면 경고).
pub fn refund_reserved_round(records: &mut JValue, record_path: &Path, reservation: &Reservation, out: &Out) -> Result<bool, EngineError> {
    let entry = review_ticket_entry(records, &reservation.review_ticket, record_path)?;
    if !refund_round(entry, &reservation.round_id)? {
        return Ok(false);
    }
    let refunded_budget = match session_budget_state(records, record_path)? {
        Some(mut state) => refund_session_budget_round(&mut state, &reservation.session_budget_id).then_some(state),
        None => None,
    };
    match refunded_budget {
        Some(state) => put_session_budget(records, &state),
        None => out.err_line(SESSION_BUDGET_GENERATION_WARNING),
    }
    Ok(true)
}

/// `_release_round_reservation` — 호출 없이 끝난 실행의 예약을 잠금 안에서 환불하고 저장한다. 실제로 되돌렸으면 고지 뒤 참. 잠금·쓰기
/// 실패는 엔진 오류다(D10).
pub fn release_round_reservation(ctx: &Ctx, home: &Home, reservation: &Reservation, reason: &str) -> Result<bool, PmError> {
    let path = round_record_path(home);
    let refunded = round_record_lock(home, || {
        let mut records = load_round_records(home)?;
        let refunded = refund_reserved_round(&mut records, &path, reservation, ctx.out)?;
        save_round_records(ctx, home, &records)?;
        Ok(refunded)
    })?;
    if refunded {
        ctx.out.err_line(&format!(
            "라운드 예약 환불: 리뷰 집계 티켓 {} — {reason}(으)로 호출 없이 중단했습니다(상한·세션 호출 예산 미소진).",
            reservation.review_ticket
        ));
    }
    Ok(refunded)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::git::scripted::ScriptedGit;
    use crate::harness::delegate_fixture::Fixture;
    use crate::review_rounds::write_records;
    use crate::worktree_git::slot_fixture::{FIXED_CLOCK, FIXED_UTC};
    use pm_core::reviewer_result::{detect_output_contamination, parse_verdict};
    use pm_pycompat::pyjson::loads;
    use std::path::PathBuf;

    pub(crate) const PASS: &str = "판정: 통과\n\n**must-fix** (반드시 수정):\n- 없음\n";
    pub(crate) const REJECT_ONE: &str = "판정: 반려\n\n**must-fix** (반드시 수정):\n- 하나\n";

    /// 결과 하나(자식 있었음).
    pub(crate) fn outcome(ok: bool, answer: &str) -> ReviewOutcome {
        ReviewOutcome {
            reviewer: "codex".into(),
            ok,
            output: answer.into(),
            answer: answer.into(),
            log: String::new(),
            reply_extraction_failed: false,
            verdict: parse_verdict(answer),
            contamination: detect_output_contamination(answer),
            file: PathBuf::from("raw.txt"),
            started: true,
            transport_residue: None,
        }
    }

    fn records(text: &str) -> JValue {
        loads(text).unwrap()
    }

    fn rows_of(value: &JValue) -> &[JValue] {
        match value {
            JValue::Arr(rows) => rows,
            other => panic!("배열이 아님: {other:?}"),
        }
    }

    fn path() -> PathBuf {
        PathBuf::from("rec.json")
    }

    fn error(result: Result<Option<SessionBudget>, EngineError>) -> String {
        result.unwrap_err().lines().join("\n")
    }

    /// 설계 6.2절의 일곱 손상(D4·D5) — 다시 세지 않고 엔진 오류.
    #[test]
    fn session_budget_state_rejects_every_damaged_section() {
        let head = "[엔진 오류] ValueError: 리뷰 라운드 기록 형식 오류: rec.json wave — ";
        for (wave, tail) in [
            (r#"{"count": 1, "records": []}"#, "예약 키 `wave` 자리의 옛 리뷰 집계 티켓 항목"),
            (r#"[1]"#, "`wave` 절 형식 오류(list)"),
            (r#"{"id": "a", "spent": -1}"#, "`wave.spent` 음수(-1)"),
            (r#"{"id": "a", "spent": "x"}"#, "`wave.spent` 값 손상('x')"),
            (r#"{"spent": 1}"#, "`wave.id` 없음"),
            (r#"{"id": "", "spent": 1}"#, "`wave.id` 값 손상('')"),
            (r#"{"id": "a", "started": 5}"#, "`wave.started` 값 손상(5)"),
        ] {
            let data = records(&format!("{{\"wave\": {wave}}}"));
            assert_eq!(error(session_budget_state(&data, &path())), format!("{head}{tail}"), "{wave}");
        }
        let empty_started = records(r#"{"wave": {"id": "a", "started": ""}}"#);
        assert!(error(session_budget_state(&empty_started, &path())).ends_with("`wave.started` 값 손상('')"));
    }

    /// Python `test_legacy_record_without_session_budget_section_starts_a_fresh_session_budget`·`test_session_budget_state_keeps_an_existing_generation_id`.
    #[test]
    fn missing_section_is_a_first_run_and_an_existing_generation_is_kept() {
        assert_eq!(session_budget_state(&records(r#"{"T-1": {}}"#), &path()).unwrap(), None);
        assert_eq!(session_budget_state(&records(r#"{"wave": null}"#), &path()).unwrap(), None);
        let kept = session_budget_state(&records(r#"{"wave": {"id": "gen-1", "started": "s", "spent": 3}}"#), &path()).unwrap().unwrap();
        assert_eq!(kept, SessionBudget { id: "gen-1".into(), started: Some("s".into()), spent: 3 });
        let fresh = new_session_budget().unwrap();
        assert_eq!((fresh.id.len(), fresh.started, fresh.spent), (32, None, 0));
    }

    /// Python `test_refund_session_budget_round_clears_started_only_when_the_session_budget_empties`·`…_ignores_another_generation`·
    /// `test_early_refund_never_charges_a_session_budget_that_was_reset_meanwhile`(다른 세대는 건드리지 않는다).
    #[test]
    fn refund_session_budget_round_rules() {
        let mut state = SessionBudget { id: "g".into(), started: Some("t".into()), spent: 2 };
        assert!(refund_session_budget_round(&mut state, "g"));
        assert_eq!((state.spent, state.started.as_deref()), (1, Some("t")));
        assert!(refund_session_budget_round(&mut state, "g"));
        assert_eq!((state.spent, state.started.as_deref()), (0, None));
        let mut other = SessionBudget { id: "new".into(), started: Some("t".into()), spent: 1 };
        assert!(!refund_session_budget_round(&mut other, "old"));
        assert_eq!(other.spent, 1);
        let mut spend = SessionBudget { id: "g".into(), started: None, spent: 0 };
        spend_session_budget_round(&mut spend, &FIXED_CLOCK);
        spend_session_budget_round(&mut spend, &FIXED_CLOCK);
        assert_eq!((spend.spent, spend.started.as_deref()), (2, Some(FIXED_UTC)));
    }

    /// Python `test_refund_keeps_concurrent_reservation_accounting_consistent` — 두 예약 가운데 앞 것을 환불해도 순번은 다시 쓰지 않고 남은 예약의
    /// 집계가 맞는다.
    #[test]
    fn refund_keeps_concurrent_reservation_accounting_consistent() {
        let mut entry = loads(r#"{"count": 0, "sequence": 0, "records": [], "rounds": []}"#).unwrap();
        crate::review_rounds::reserve_round(&mut entry, "first", None, None, &FIXED_CLOCK).unwrap();
        crate::review_rounds::reserve_round(&mut entry, "second", None, None, &FIXED_CLOCK).unwrap();
        assert!(crate::review_rounds::refund_round(&mut entry, "first").unwrap());
        if let JValue::Obj(pairs) = &mut entry {
            for (key, value) in pairs.iter_mut() {
                if let (true, JValue::Arr(rows)) = (key == "records", value) {
                    if let JValue::Obj(fields) = &mut rows[0] {
                        fields.push(("verdict".into(), JValue::Bool(true)));
                    }
                }
            }
        }
        assert_eq!((entry.get("count").and_then(JValue::as_int), entry.get("sequence").and_then(JValue::as_int)), (Some(1), Some(2)));
        let counts = round_counts(&entry).unwrap();
        assert_eq!((counts.total, counts.verdicts, counts.incomplete), (1, 1, 0));
        crate::review_rounds::reserve_round(&mut entry, "third", None, None, &FIXED_CLOCK).unwrap();
        let numbers: Vec<Option<i128>> = match entry.get("records") {
            Some(JValue::Arr(rows)) => rows.iter().map(|row| row.get("number").and_then(JValue::as_int)).collect(),
            _ => Vec::new(),
        };
        assert_eq!(numbers, [Some(2), Some(3)]);
    }

    /// Python `test_review_ticket_entry_refuses_the_reserved_key_loudly` 와 D6(count 와 예약 행 수가 다름).
    #[test]
    fn review_ticket_entry_refuses_reserved_key_and_count_mismatch() {
        let mut data = records("{}");
        assert!(review_ticket_entry(&mut data, "wave", &path()).unwrap_err().detail.contains("예약 키를 리뷰 집계 티켓으로 쓸 수 없습니다"));
        for (count, rows) in [(2, 1), (0, 1)] {
            let row = r#"{"id": "a", "sequence": 1}"#;
            let listed = vec![row; rows].join(", ");
            let mut data = records(&format!("{{\"T-1\": {{\"count\": {count}, \"records\": [{listed}]}}}}"));
            let error = review_ticket_entry(&mut data, "T-1", &path()).unwrap_err().lines().join("\n");
            assert_eq!(error, format!("[엔진 오류] ValueError: 리뷰 라운드 기록 형식 오류: rec.json T-1 — count={count} 이 예약 행 수 {rows} 과 다르다"));
        }
        let mut fine = records(r#"{"T-1": {"count": 1, "records": [{"id": "a", "sequence": 1, "verdict": true}]}}"#);
        let entry = review_ticket_entry(&mut fine, "T-1", &path()).unwrap().clone();
        assert_eq!(round_counts(&entry).unwrap(), RoundCounts { total: 1, verdicts: 1, incomplete: 0 });
    }

    /// Python `test_derivation_helper_sets_the_review_ticket_and_returns_one_line`·`test_report_surface_is_not_a_derivation_target`·
    /// `test_resolve_review_surface_is_not_a_derivation_target`·`test_resolve_review_surface_warns_that_no_review_ticket_is_ignored`.
    #[test]
    fn derivation_rules() {
        let derived = derive_review_ticket(None, Some("T-0007"), false, false, false).unwrap();
        assert_eq!(derived.review_ticket.as_deref(), Some("T-0007"));
        assert_eq!(derived.notice.unwrap().lines().count(), 1);
        assert!(derive_review_ticket(None, Some("T-0007"), false, true, false).unwrap().notice.unwrap().contains("미리보기라"));
        for surface_args in [(None, Some("T-0007"), true), (Some("T-1"), Some("T-0007"), true)] {
            let kept = derive_review_ticket(surface_args.0, surface_args.1, surface_args.2, false, true).unwrap();
            assert_eq!((kept.review_ticket.as_deref(), kept.notice), (surface_args.0, None));
        }
        assert!(derive_review_ticket(Some("T-1"), None, true, false, false).unwrap_err().starts_with("오류: `--no-review-ticket` 과 `--review-ticket T-1`"));
        assert!(derive_review_ticket(None, Some("wave"), false, false, false).unwrap_err().starts_with("오류: `--ticket wave` 는 라운드 기록의 예약 키"));
        assert_eq!(derive_review_ticket(Some("X"), Some("T-0007"), false, false, false).unwrap(), DerivedReviewTicket { review_ticket: Some("X".into()), notice: None });
        assert_eq!(derive_review_ticket(None, Some("T-0007"), true, false, false).unwrap(), DerivedReviewTicket::default());
    }

    /// 산출 꼴과 Python `test_outcome_keeps_its_sequence_when_records_are_cleared_away` — 순번·시각·지문은 예약 때 값이다(S12).
    #[test]
    fn outcome_keeps_its_sequence_when_records_are_cleared_away() {
        let reservation = Reservation {
            review_ticket: "T-1".into(),
            round_id: "rid".into(),
            sequence: 7,
            started_at: "S".into(),
            target_rev: Some("sha256:x".into()),
            session_budget_id: "g".into(),
        };
        let produced = round_outcome(&outcome(true, REJECT_ONE), &reservation, &FIXED_CLOCK).unwrap();
        assert_eq!(
            pm_pycompat::pyjson::dumps(&produced, pm_pycompat::pyjson::JsonLayout::OneLine),
            format!("{{\"ts\": \"{FIXED_UTC}\", \"id\": \"rid\", \"sequence\": 7, \"started_at\": \"S\", \"target_rev\": \"sha256:x\", \"verdict\": 1, \"must_fix\": 1, \"suggestions\": null}}")
        );
        let mut data = records(r#"{"T-1": {"count": 0, "sequence": 9, "records": [], "rounds": []}}"#);
        finish_reserved_round(&mut data, &path(), &reservation, &outcome(true, REJECT_ONE), produced, &FIXED_CLOCK).unwrap();
        let rounds = data.get("T-1").unwrap().get("rounds").unwrap();
        assert_eq!(rows_of(rounds).len(), 1);
        assert_eq!(rows_of(rounds)[0].get("sequence").and_then(JValue::as_int), Some(7));
        let unknown = round_outcome(&outcome(true, "판정: 반려\n"), &reservation, &FIXED_CLOCK).unwrap();
        assert_eq!(unknown.get("must_fix"), Some(&JValue::Null));
        assert_eq!(round_outcome(&outcome(false, PASS), &reservation, &FIXED_CLOCK).unwrap().get("verdict").and_then(JValue::as_int), Some(1));
    }

    /// Python `test_refund_is_skipped_when_the_reservation_record_vanishes` — 예약 행이 없으면 아무것도 바꾸지 않는다.
    #[test]
    fn refund_is_skipped_when_the_reservation_record_vanishes() {
        let fixture = Fixture::new();
        let reservation = Reservation { review_ticket: "T-1".into(), round_id: "gone".into(), sequence: 1, started_at: "S".into(), target_rev: None, session_budget_id: "g".into() };
        let mut data = records(r#"{"T-1": {"count": 0, "records": []}, "wave": {"id": "g", "started": "S", "spent": 1}}"#);
        assert!(!refund_reserved_round(&mut data, &path(), &reservation, &fixture.out).unwrap());
        assert_eq!(session_budget_state(&data, &path()).unwrap().unwrap().spent, 1);
        let mut present = records(r#"{"T-1": {"count": 1, "records": [{"id": "gone", "sequence": 1}]}, "wave": {"id": "other", "started": "S", "spent": 1}}"#);
        assert!(refund_reserved_round(&mut present, &path(), &reservation, &fixture.out).unwrap());
        assert_eq!(session_budget_state(&present, &path()).unwrap().unwrap().spent, 1, "다른 세대는 그대로");
        assert!(fixture.stderr().contains(SESSION_BUDGET_GENERATION_WARNING));
    }

    /// 예약 흐름의 시험 홈.
    pub(crate) struct Ledger {
        pub fixture: Fixture,
    }

    impl Ledger {
        pub fn new() -> Ledger {
            Ledger { fixture: Fixture::new() }
        }

        pub fn path(&self) -> PathBuf {
            round_record_path(&self.fixture.home)
        }

        pub fn seed(&self, text: &str) {
            write_records(&self.path(), &records(text)).unwrap();
        }

        pub fn data(&self) -> JValue {
            loads(&std::fs::read_to_string(self.path()).unwrap()).unwrap()
        }

        pub fn reserve(&self, conf: &[(&str, &str)], reset: bool, wall: Option<i64>, interrupt: Option<&InterruptGuard>) -> BudgetDecision {
            let conf: Vec<(String, String)> = conf.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            let git = ScriptedGit::new();
            let ctx = self.fixture.ctx(&git);
            let req = BudgetRequest { review_ticket: Some("T-1"), reset_session_budget: reset, conf: &conf, wall_timeout_sec: wall, target_rev: Some("sha256:t"), interrupt };
            reserve_round_budget(&ctx, &self.fixture.home, &req).unwrap()
        }

        pub fn marker(&self) -> String {
            std::fs::read_to_string(self.path().with_file_name("release-must-fix")).unwrap_or_default()
        }
    }

    fn round(sequence: i64, must_fix: &str, verdict: i64) -> String {
        format!(r#"{{"ts": "2026-12-01T00:00:0{sequence}+00:00", "id": "r{sequence}", "sequence": {sequence}, "started_at": "x", "target_rev": null, "verdict": {verdict}, "must_fix": {must_fix}, "suggestions": null}}"#)
    }

    fn done_row(sequence: i64) -> String {
        format!(r#"{{"id": "r{sequence}", "number": {sequence}, "sequence": {sequence}, "started_at": "2026-12-01T00:00:00+00:00", "target_rev": null, "deadline": null, "finished_at": "f", "verdict": true}}"#)
    }

    fn entry_with(rounds: &[String], extra_rows: &[String]) -> String {
        let mut rows: Vec<String> = (1..=rounds.len() as i64).map(done_row).collect();
        rows.extend(extra_rows.iter().cloned());
        format!(r#"{{"T-1": {{"count": {}, "sequence": {}, "resolution": null, "records": [{}], "rounds": [{}]}}}}"#, rows.len(), rows.len(), rows.join(", "), rounds.join(", "))
    }

    /// 마무리 조건 — 상한 아래 통과, 상한(깨끗·미해소), 증가는 상한 전 차단, 마지막 미상은 미해소, 산출 차례는 예약 순번
    /// (Python `test_convergence_passes_below_the_cap`·`…_blocks_at_the_cap_even_when_clean`·`…_blocks_at_the_cap_with_unresolved_defects`·
    /// `…_blocks_on_increase_before_the_cap`·`…_treats_unknown_last_round_as_unresolved`·`test_series_reads_reservation_order_not_append_order`·
    /// `test_unknown_must_fix_is_not_folded_into_zero`·`test_an_upgrade_pass_becomes_the_latest_over_a_legacy_rejection`).
    #[test]
    fn convergence_judgments_through_the_reservation() {
        let cases: [(&[String], Option<&str>); 6] = [
            (&[round(1, "2", 1)], None),
            (&[round(1, "1", 1), round(2, "0", 0)], Some("라운드 상한 도달\n")),
            (&[round(1, "2", 1), round(2, "1", 1)], Some("라운드 상한 도달 · must_fix 미해소")),
            (&[round(1, "1", 1), round(2, "null", 1)], Some("must_fix 추이 [1 → 미상]")),
            (&[round(2, "1", 1), round(1, "3", 1)], Some("must_fix 추이 [3 → 1]")),
            (&[round(1, "1", 1), round(2, "3", 1)], Some("직전 라운드 대비 must_fix 증가(발산)")),
        ];
        for (rounds, refusal) in cases {
            let ledger = Ledger::new();
            ledger.seed(&entry_with(rounds, &[]));
            let conf: &[(&str, &str)] = if rounds.len() == 2 && refusal.is_some_and(|text| text.contains("발산")) { &[("additional_reviewer.rounds_max", "5")] } else { &[] };
            let decision = ledger.reserve(conf, false, None, None);
            match refusal {
                None => assert!(matches!(decision, BudgetDecision::Reserved(_)), "{rounds:?}"),
                Some(text) => {
                    assert_eq!(decision, BudgetDecision::Refused, "{rounds:?}");
                    assert!(ledger.fixture.stderr().contains(text), "{}", ledger.fixture.stderr());
                }
            }
        }
    }

    /// 진행 중 예약은 상한에 들고(기한 앞), 기한이 지난 예약은 들지 않는다. 예약은 자기 기한을 새기고 짧은 호출 시간 제한이 긴 예약을
    /// 만료시키지 않는다(Python `test_inflight_reservation_counts_toward_the_convergence_cap`·`test_fresh_reservation_counts_but_a_timed_out_one_does_not`·
    /// `test_reservation_stamps_its_own_deadline`·`test_a_short_caller_timeout_does_not_expire_a_long_running_reservation`).
    #[test]
    fn inflight_reservations_and_deadlines() {
        let live = r#"{"id": "live", "number": 2, "sequence": 2, "started_at": "2026-12-09T23:59:00+00:00", "target_rev": null, "deadline": "2026-12-10T01:00:00+00:00"}"#;
        let stale = r#"{"id": "old", "number": 2, "sequence": 2, "started_at": "2026-12-09T00:00:00+00:00", "target_rev": null, "deadline": "2026-12-09T01:00:00+00:00"}"#;
        for (row, blocked) in [(live, true), (stale, false)] {
            let ledger = Ledger::new();
            ledger.seed(&entry_with(&[round(1, "1", 1)], &[row.to_string()]));
            let decision = ledger.reserve(&[("additional_reviewer.incomplete_rounds_max", "5")], false, Some(10), None);
            assert_eq!(decision == BudgetDecision::Refused, blocked, "{row}");
        }
        let ledger = Ledger::new();
        let BudgetDecision::Reserved(reservation) = ledger.reserve(&[], false, Some(3600), None) else { panic!("예약") };
        let rows = ledger.data().get("T-1").unwrap().get("records").unwrap().clone();
        let row = &rows_of(&rows)[0];
        assert_eq!(row.get("deadline").and_then(JValue::as_str), Some("2026-12-10T01:00:00+00:00"));
        assert_eq!((reservation.sequence, reservation.target_rev.as_deref()), (1, Some("sha256:t")));
    }

    /// 미완 상한 — 판정 없는 호출이 상한에 닿으면 거절(Python `test_timeout_uses_separate_incomplete_retry_limit` 의 예약 몫).
    #[test]
    fn incomplete_rounds_reach_their_own_limit() {
        let ledger = Ledger::new();
        let rows = [r#"{"id": "a", "sequence": 1, "started_at": "x", "deadline": null, "finished_at": "f", "verdict": false}"#, r#"{"id": "b", "sequence": 2, "started_at": "x", "deadline": null, "finished_at": "f", "verdict": false}"#];
        ledger.seed(&format!(r#"{{"T-1": {{"count": 2, "sequence": 2, "records": [{}], "rounds": []}}}}"#, rows.join(", ")));
        assert_eq!(ledger.reserve(&[], false, None, None), BudgetDecision::Refused);
        assert!(ledger.fixture.stderr().contains("오류: 추가 리뷰어 미완 라운드 상한 도달 — 리뷰 집계 티켓 T-1 · count=2(판정 0 · 미완 2)"));
        assert_eq!(ledger.reserve(&[("additional_reviewer.incomplete_rounds_max", "3")], false, None, None).is_reserved(), true);
    }

    /// 세션 예산 소진 거절과 리셋 승인(거절돼도 승인은 저장, 리셋은 미완 상한을 열지 않는다).
    #[test]
    fn session_budget_refusal_and_reset() {
        let ledger = Ledger::new();
        ledger.seed(r#"{"T-1": {"count": 0, "records": []}, "wave": {"id": "g", "started": "2026-12-01T00:00:00+00:00", "spent": 2}}"#);
        assert_eq!(ledger.reserve(&[("additional_reviewer.session_budget", "2")], false, None, None), BudgetDecision::Refused);
        assert!(ledger.fixture.stderr().contains("오류: 세션 호출 예산 소진 — `--reset-session-budget` 으로 재개(예산 리셋)\n  리뷰 집계 티켓 T-1 · 세션 호출 예산 spent=2 (예산 2 · 시작 2026-12-01T00:00:00+00:00)"));
        let BudgetDecision::Reserved(reservation) = ledger.reserve(&[("additional_reviewer.session_budget", "2")], true, None, None) else { panic!("재개") };
        assert_ne!(reservation.session_budget_id, "g");
        assert!(ledger.fixture.stderr().contains("세션 호출 예산 승인 재개: spent 리셋 (예산 2)."));
        let wave = ledger.data().get("wave").unwrap().clone();
        assert_eq!((wave.get("spent").and_then(JValue::as_int), wave.get("started").and_then(JValue::as_str)), (Some(1), Some(FIXED_UTC)));
    }

    /// 깃발이 선 뒤 예약 잠금 안 확인 자리 — 아무것도 쓰지 않는다(S7, 10장 첫 자리).
    #[test]
    fn interrupt_inside_the_reservation_lock_writes_nothing() {
        use std::sync::atomic::AtomicBool;
        use std::sync::Arc;
        let ledger = Ledger::new();
        ledger.seed(r#"{"T-1": {"count": 0, "records": []}, "wave": {"id": "g", "started": null, "spent": 0}}"#);
        let before = std::fs::read(ledger.path()).unwrap();
        let guard = InterruptGuard::with_flag(Arc::new(AtomicBool::new(true)));
        assert_eq!(ledger.reserve(&[], true, None, Some(&guard)), BudgetDecision::Interrupted);
        assert_eq!(std::fs::read(ledger.path()).unwrap(), before);
        assert!(ledger.fixture.stderr().contains("[엔진 오류] KeyboardInterrupt: Ctrl+C 로 멈췄다: 라운드 예약 전(리뷰어 호출 0, 기록 변경 0)"));
        // F-003 — 거절 갈래(미마감 예약 행 하나로 미완 상한 1)로 가는 `--reset-session-budget` 실행도 깃발이 섰으면 승인(새 세대)을 쓰지 않는다.
        let refused = Ledger::new();
        refused.seed(r#"{"T-1": {"count": 1, "sequence": 1, "records": [{"id": "open", "number": 1, "sequence": 1, "started_at": "2026-12-01T00:00:00+00:00", "target_rev": null, "deadline": null}]}, "wave": {"id": "g", "started": null, "spent": 0}}"#);
        let before = std::fs::read(refused.path()).unwrap();
        let guard = InterruptGuard::with_flag(Arc::new(AtomicBool::new(true)));
        let conf = [("additional_reviewer.incomplete_rounds_max", "1")];
        assert_eq!(refused.reserve(&conf, true, None, Some(&guard)), BudgetDecision::Interrupted);
        assert_eq!(std::fs::read(refused.path()).unwrap(), before, "깃발이 선 뒤 승인 저장도 없다");
        assert!(!refused.fixture.stderr().contains("세션 호출 예산 승인"), "{}", refused.fixture.stderr());
    }

    /// F-001 — 리뷰 집계 티켓 항목의 값이 객체가 아니면(글·null·배열) 빈 항목으로 읽지 않고 첫 기록 쓰기 앞 형식 오류다. 키가 없을 때만
    /// 빈 항목(count 0)으로 시작한다.
    #[test]
    fn damaged_review_ticket_entry_is_a_format_error() {
        for (raw, kind) in [(r#""garbage""#, "str"), ("null", "NoneType"), ("[]", "list")] {
            let mut data = records(&format!(r#"{{"R-1": {raw}}}"#));
            let before = data.clone();
            let error = review_ticket_entry(&mut data, "R-1", &path()).unwrap_err();
            assert_eq!(error.lines().join("\n"), format!("[엔진 오류] ValueError: 리뷰 라운드 기록 형식 오류: rec.json R-1 — 리뷰 집계 티켓 항목 형식 오류({kind})"));
            assert_eq!(data, before, "{raw}");
        }
        // 항목 안쪽 손상(R4-03 `review_ticket_entry_corruption` 의 꼴) — `rounds` 가 글·객체·수, 행이 글·수, `resolution` 이 글.
        for (inner, note) in [
            (r#"{"count": 0, "records": [], "rounds": "x"}"#, "`rounds` 형식 오류(str) — 라운드 이력 해석 불가"),
            (r#"{"count": 0, "records": [], "rounds": {"a": 1}}"#, "`rounds` 형식 오류(dict) — 라운드 이력 해석 불가"),
            (r#"{"count": 0, "records": [], "rounds": 3}"#, "`rounds` 형식 오류(int) — 라운드 이력 해석 불가"),
            (r#"{"count": 0, "records": [], "rounds": ["x"]}"#, "`rounds` 에 매핑이 아닌 원소 — 라운드 이력 해석 불가"),
            (r#"{"count": 0, "records": [], "rounds": [{"verdict": 1, "must_fix": 1}, 7]}"#, "`rounds` 에 매핑이 아닌 원소 — 라운드 이력 해석 불가"),
            (r#"{"count": 0, "records": [], "resolution": "pm-verified"}"#, "`resolution` 형식 오류(str) — 처분 선언 해석 불가"),
        ] {
            let mut data = records(&format!(r#"{{"R-1": {inner}}}"#));
            let before = data.clone();
            let error = review_ticket_entry(&mut data, "R-1", &path()).unwrap_err();
            assert_eq!(error.lines().join("\n"), format!("[엔진 오류] ValueError: 리뷰 라운드 기록 형식 오류: rec.json R-1 — {note}"), "{inner}");
            assert_eq!(data, before, "{inner}");
        }
        // 정상 꼴: 키 없음은 빈 항목(count 0), `rounds`·`resolution` 이 null 이면 없음과 같다(R4-03 판정과 릴리즈 경로가 같게 본다).
        let mut data = records(r#"{"R-2": {"count": 0, "records": []}}"#);
        let entry = review_ticket_entry(&mut data, "R-1", &path()).unwrap();
        assert_eq!(entry.get("count").and_then(JValue::as_int), Some(0));
        let mut data = records(r#"{"R-1": {"count": 0, "records": [], "rounds": null, "resolution": null}}"#);
        assert!(review_ticket_entry(&mut data, "R-1", &path()).is_ok());
    }

    /// 표식 차례(S4) — 남은 지적이 있으면 `blocked` 를 기록보다 먼저 쓴다: 기록 쓰기가 실패해도 `blocked` 가 남는다. 없으면 기록 뒤 `clear`.
    #[test]
    fn marker_is_blocked_before_and_clear_after_the_record() {
        let ledger = Ledger::new();
        let git = ScriptedGit::new();
        let ctx = ledger.fixture.ctx(&git);
        let clean = records(&entry_with(&[round(1, "0", 0)], &[]));
        save_round_records(&ctx, &ledger.fixture.home, &clean).unwrap();
        assert_eq!(ledger.marker(), "clear\n");
        std::fs::create_dir_all(PathBuf::from(format!("{}.tmp", ledger.path().display()))).unwrap();
        let blocked = records(&entry_with(&[round(1, "2", 1)], &[]));
        assert!(save_round_records(&ctx, &ledger.fixture.home, &blocked).is_err());
        assert_eq!(ledger.marker(), "blocked\n", "기록 쓰기 실패 전에 blocked");
        std::fs::remove_dir(PathBuf::from(format!("{}.tmp", ledger.path().display()))).unwrap();
        std::fs::create_dir_all(PathBuf::from(format!("{}.tmp", ledger.path().display()))).unwrap();
        assert!(save_round_records(&ctx, &ledger.fixture.home, &clean).is_err());
        assert_eq!(ledger.marker(), "blocked\n", "clear 는 기록 뒤라 기록 실패면 쓰지 않는다");
    }

    /// D16 — 남은 must-fix 판정이 실패하면(선언된 처분의 티켓 명세가 UTF-8 아님) `blocked` 를 쓴 뒤 엔진 오류다.
    #[test]
    fn judgment_failure_marks_blocked_then_fails() {
        let ledger = Ledger::new();
        let git = ScriptedGit::new();
        let ctx = ledger.fixture.ctx(&git);
        let tickets = ledger.fixture.root().join(".project_manager/board/tickets");
        std::fs::create_dir_all(tickets.join("open")).unwrap();
        let mut broken = b"---\nid: T-1\n---\n".to_vec();
        broken.push(0xff);
        std::fs::write(tickets.join("open/T-1-x.md"), broken).unwrap();
        let home = crate::paths::home_at(ledger.fixture.root(), None, None).unwrap();
        let declared = r#"{"T-1": {"count": 1, "sequence": 1, "resolution": {"kind": "pm-verified", "ts": "t", "must_fix": 2, "round_sequence": 1, "rounds": 1}, "records": [{"id": "r1", "sequence": 1, "verdict": true}], "rounds": [{"sequence": 1, "verdict": 1, "must_fix": 2}]}}"#;
        assert!(save_round_records(&ctx, &home, &records(declared)).is_err());
        assert_eq!(ledger.marker(), "blocked\n");
        assert!(!ledger.path().exists(), "기록은 쓰지 않았다");
    }

    impl BudgetDecision {
        fn is_reserved(&self) -> bool {
            matches!(self, BudgetDecision::Reserved(_))
        }
    }
}
