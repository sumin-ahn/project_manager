//! 남은 must-fix 판정과 표시 교체 (Python `app/completion_check.py` 의 릴리즈 몫).
//!
//! 판정 입력은 리뷰 라운드 기록(라이브 시험 기록과 같은 `.local`)뿐이다. 판정과 표시 교체는 그 기록 옆 `review_rounds.lock` 한
//! 잠금 안이다. 판정이 실패하면(기록 손상, 명세 읽기 실패, 라운드 폴더 오류) 표시를 `blocked` 로 쓴 뒤 엔진 오류다(D7). 추가
//! 리뷰어 역할 하나만 다룬다(채널 인자를 두지 않는다).

use crate::ctx::Ctx;
use crate::fs::{exclusive_file_lock, read_text_keep_newlines, FsError, DEFAULT_LOCK_MODE};
use crate::paths::tickets_dir;
use crate::release::{release_rounds_lock, release_rounds_records, write_release_must_fix_marker};
use crate::review_rounds::{read_records, review_ticket_disposition_problem, review_ticket_residual_must_fix};
use crate::stores::{load_rounds, RoundsLoadError};
use crate::ticket_store::find_ticket_exact;
use pm_core::exit::{EngineError, PmError};
use pm_core::review::ADDITIONAL_REVIEWER_ROLE;
use pm_core::review_state::{pm_verified_evidence_problem, review_engine_error};
use pm_core::reviewer_budget::SESSION_BUDGET_SECTION_KEY;
use pm_pycompat::pyjson::JValue;
use std::path::Path;

/// `_pm_verified_delegate_problem` + `_pm_verified_evidence_problem` — 리뷰 집계 티켓의 pm-verified 처분 증거를 추가 리뷰어 역할로
/// 다시 확인한다. 범위 하한은 그 항목의 남은 must-fix 수다. 티켓이 없으면 사유 글, 명세·라운드 읽기 실패는 엔진 오류다.
pub fn review_ticket_pm_verified_problem(ctx: &Ctx, tid: &str, entry: &JValue) -> Result<Option<String>, EngineError> {
    let Some((_, path)) = find_ticket_exact(&ctx.home, tid)? else {
        return Ok(Some(format!("티켓을 찾지 못했습니다: {tid}")));
    };
    let spec = read_text_keep_newlines(&path)?;
    let rounds = load_rounds(&tickets_dir(&ctx.home), tid).map_err(|error| match error {
        RoundsLoadError::Rounds(error) => EngineError::new("RoundsError", error.0),
        RoundsLoadError::Engine(error) => error,
    })?;
    let floor = match review_ticket_residual_must_fix(entry) {
        None => None,
        Some(count) => Some(
            usize::try_from(count).map_err(|_| EngineError::new("OverflowError", format!("남은 must-fix 수가 너무 크다: {count}")))?,
        ),
    };
    pm_verified_evidence_problem(&spec, &rounds, ADDITIONAL_REVIEWER_ROLE, floor).map_err(review_engine_error)
}

/// `_unresolved_must_fix_data` — 읽은 라운드 기록(최상위 객체의 항목)의 남은 must-fix 차단 사유. 키 차례로 보고 예약 키는 건너뛴다.
pub fn unresolved_must_fix_data(ctx: &Ctx, records: &[(String, JValue)]) -> Result<Vec<String>, EngineError> {
    let mut sorted: Vec<&(String, JValue)> = records.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let mut problems = Vec::new();
    for (review_ticket, entry) in sorted {
        if review_ticket == SESSION_BUDGET_SECTION_KEY {
            continue;
        }
        let recheck = || review_ticket_pm_verified_problem(ctx, review_ticket, entry);
        if let Some(problem) = review_ticket_disposition_problem(review_ticket, entry, true, Some(&recheck))? {
            problems.push(problem);
        }
    }
    Ok(problems)
}

/// `_unresolved_must_fix_review_tickets(home, record_path)` — 기록이 없으면 빈 목록, 손상·옛 형식은 엔진 오류(D7).
pub fn unresolved_must_fix_review_tickets(ctx: &Ctx, record_path: &Path) -> Result<Vec<String>, EngineError> {
    match read_records(record_path)? {
        JValue::Obj(records) => unresolved_must_fix_data(ctx, &records),
        _ => unreachable!("read_records 는 객체만 돌려준다"),
    }
}

/// `sync_release_must_fix_marker` 의 실패 — 잠금·표시 쓰기 실패(`Marker`, 부르는 쪽이 안내 글과 rc 1), 표시를 `blocked` 로 쓴 뒤의
/// 판정 오류(`Judgment`, 엔진 오류).
#[derive(Debug)]
pub enum MarkerSyncError {
    Marker(EngineError),
    Judgment(EngineError),
}

/// `_sync_release_must_fix_marker(home, flag)` — 라운드 기록 잠금 안에서 판정하고 표시를 바꾼다. 판정이 실패하면 같은 잠금 안에서
/// 표시를 `blocked` 로 쓴다(D7).
pub fn sync_release_must_fix_marker(ctx: &Ctx, flag: &Path) -> Result<Vec<String>, MarkerSyncError> {
    let record_path = release_rounds_records(flag);
    let marker_error = |error: FsError| PmError::Engine(EngineError::from(error));
    let outcome = exclusive_file_lock(&release_rounds_lock(&record_path), DEFAULT_LOCK_MODE, || {
        match unresolved_must_fix_review_tickets(ctx, &record_path) {
            Ok(problems) => {
                write_release_must_fix_marker(flag, !problems.is_empty()).map_err(marker_error)?;
                Ok(Ok(problems))
            }
            Err(judgment) => {
                write_release_must_fix_marker(flag, true).map_err(|error| marker_error(error))?;
                Ok(Err(judgment))
            }
        }
    });
    match outcome {
        Ok(Ok(problems)) => Ok(problems),
        Ok(Err(judgment)) => Err(MarkerSyncError::Judgment(judgment)),
        Err(PmError::Engine(error)) => Err(MarkerSyncError::Marker(error)),
        Err(PmError::Reject(text)) => Err(MarkerSyncError::Marker(EngineError::new("OSError", text))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree_pool::fake::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// D7 — 라운드 기록이 손상이면 판정 오류이고, 그 전에 표시는 `blocked` 다(옛 `clear` 가 남지 않는다).
    #[test]
    fn judgment_error_marks_blocked_then_fails() {
        let home = PoolHome::new();
        let git = FakeGit::new();
        let ctx = home.ctx(&git);
        let flag = home.root().join(".project_manager/.local/live-test.json");
        let marker = home.root().join(".project_manager/.local/release-must-fix");
        assert_eq!(sync_release_must_fix_marker(&ctx, &flag).unwrap(), Vec::<String>::new());
        assert_eq!(std::fs::read(&marker).unwrap(), b"clear\n");
        write(&home.root().join(".project_manager/.local/review_rounds.json"), "{broken");
        let error = sync_release_must_fix_marker(&ctx, &flag).unwrap_err();
        let MarkerSyncError::Judgment(judgment) = error else { panic!("판정 오류여야 한다: {error:?}") };
        assert_eq!(judgment.kind, "JSONDecodeError");
        assert_eq!(std::fs::read(&marker).unwrap(), b"blocked\n");
        assert!(home.root().join(".project_manager/.local/review_rounds.lock").exists());
    }

    /// 예약 키(세션 호출 예산 절)는 리뷰 집계 티켓으로 세지 않는다. 처분 없는 남은 must-fix 는 사유 줄이다.
    #[test]
    fn reserved_budget_key_is_not_a_review_ticket() {
        let home = PoolHome::new();
        let git = FakeGit::new();
        let ctx = home.ctx(&git);
        let records = vec![
            (SESSION_BUDGET_SECTION_KEY.to_string(), pm_pycompat::pyjson::loads(r#"{"spent": 3}"#).unwrap()),
            ("T-0009".to_string(), pm_pycompat::pyjson::loads(r#"{"rounds": [{"sequence": 1, "must_fix": 2, "verdict": 1}]}"#).unwrap()),
        ];
        assert_eq!(unresolved_must_fix_data(&ctx, &records).unwrap(), ["  · T-0009: 최종 라운드 must_fix 2건 · 처분 선언 없음"]);
        assert_eq!(unresolved_must_fix_data(&ctx, &records[..1]).unwrap(), Vec::<String>::new());
    }

    /// 표시 잠금은 기록 자리(flag) 옆이다 — 실행 홈 `.local` 이 아니라 engine-root 의 `.local` 에 잡힌다.
    #[test]
    fn lock_follows_the_flag_not_the_home() {
        let home = PoolHome::new();
        let git = FakeGit::new();
        let ctx = home.ctx(&git);
        let engine = home.root().join("engine/.project_manager/.local");
        sync_release_must_fix_marker(&ctx, &engine.join("live-test.json")).unwrap();
        assert!(engine.join("review_rounds.lock").exists() && engine.join("release-must-fix").exists());
        assert!(!home.root().join(".project_manager/.local/review_rounds.lock").exists());
    }

    /// 잠금 파일을 열 수 없으면(자리에 폴더) 표시 쓰기 실패 갈래다.
    #[test]
    fn lock_failure_is_a_marker_error() {
        let home = PoolHome::new();
        let git = FakeGit::new();
        let ctx = home.ctx(&git);
        let local = home.root().join(".project_manager/.local");
        std::fs::create_dir_all(local.join("review_rounds.lock/inner")).unwrap();
        assert!(matches!(sync_release_must_fix_marker(&ctx, &local.join("live-test.json")), Err(MarkerSyncError::Marker(_))));
    }
}
