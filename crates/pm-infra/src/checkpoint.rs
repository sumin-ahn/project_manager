//! `pm log checkpoint` 의 본문 — 수동·압축 경계 보충 기록 덧붙이기 (Python `cli/log.py` 의 `cmd_checkpoint`).
//!
//! 차례: `--task`(빈 글은 없음)가 없으면 세션 ID 로 그 세션이 연 task 를 찾고(미해소는 거절), 이름 검사, 덧붙일 글을 만든 뒤 log 잠금 안에서
//! `current.md` 확인 → 수동이면 덧붙임 → 압축이면 경계 정하기, checkpoint 쪽 경계 표식 차지(중복이면 post 의 대기 기록을 지우고 건너뜀),
//! 덧붙임(실패하면 이번에 차지한 표식을 되돌린다), post 의 대기 기록 지우기. 막는 조건은 모두 첫 쓰기 전에 본다. `current.md` 는 읽지
//! 않는다(Python 은 압축 갈래에서 읽어 UTF-8 아닌 log 에서 실패한다, 설계 결함 D5). 경계 표식을 쓸 수 없으면 경고 뒤 덧붙여 기록을
//! 빠뜨리지 않는다(Python 은 표식 폴더 자리가 파일이면 기록을 버린다, D1). 표준 출력·오류에는 쓰지 않는다 — 결과와 경고 줄은 부르는
//! 쪽이 낸다(훅이 같은 프로세스에서 불러도 기계 출력이 섞이지 않게).

use crate::areas_store::registered_repo_names;
use crate::clock::today_local;
use crate::compaction_store::{claim_compaction_checkpoint, clear_implicit_boundary, compaction_marker_path, resolve_compaction_boundary, CompactionClaim, CompactionPhase};
use crate::ctx::Ctx;
use crate::fs::{is_file, FsError};
use crate::log_store::{append_log_locked, log_write_lock};
use crate::paths::{log_file, rel_to_repo};
use crate::session_identity::resolve_session_task;
use pm_core::ctx_recovery::{build_checkpoint_entry, inflight_safe_text, CheckpointTrigger, PRECOMPACT_BREADCRUMB};
use pm_core::exit::{EngineError, PmError};
use pm_core::identity_args::validate_task_name;
use pm_core::platform::Os;
use std::path::Path;

/// 압축 갈래의 post phase 글.
const POST_PHASE: &str = "post";

/// checkpoint 요청 — `pm log checkpoint` 인자 그대로(훅도 같은 꼴로 부른다).
#[derive(Clone, Copy, Debug)]
pub struct CheckpointRequest<'a> {
    pub task: Option<&'a str>,
    pub session_id: Option<&'a str>,
    pub trigger: CheckpointTrigger,
    pub boundary_id: Option<&'a str>,
    pub phase: Option<CompactionPhase>,
    pub breadcrumb: bool,
}

/// 결과 — 덧붙임(task 이름), 같은 경계라 건너뜀(task 이름), 거절(표준 오류 한 줄, 종료 코드 1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckpointOutcome {
    Appended(String),
    DedupSkip(String),
    Refused(String),
}

/// 결과와 표준 오류에 낼 경고 줄들(차례대로).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckpointReport {
    pub outcome: CheckpointOutcome,
    pub warnings: Vec<String>,
}

fn refused(message: String) -> CheckpointReport {
    CheckpointReport { outcome: CheckpointOutcome::Refused(message), warnings: Vec::new() }
}

/// 기록 파일이 없을 때의 엔진 오류(R5-02 다른 동작 9 와 같은 글).
fn missing_log(ctx: &Ctx, log: &Path) -> EngineError {
    EngineError::new("FileNotFoundError", format!("기록 파일 없음: {}", rel_to_repo(&ctx.home, log)))
}

/// `cmd_checkpoint(home, args)` — 이 차례로 log 에 덧붙인다. `new_id` 는 경계 ID 없는 pre·post 의 새 경계 ID 를 낸다.
pub fn append_checkpoint(ctx: &Ctx, request: &CheckpointRequest, new_id: &dyn Fn() -> Result<String, EngineError>) -> Result<CheckpointReport, PmError> {
    let task = match request.task.filter(|task| !task.is_empty()) {
        Some(task) => task.to_string(),
        None => match resolve_session_task(&ctx.home, request.session_id).map_err(EngineError::from)? {
            Ok(task) => task,
            Err(miss) => {
                return Ok(refused(format!(
                    "[중단] checkpoint 세션 task 미해소: {}. --task 이름 을 주거나 이 세션에서 pm bootstrap --task 이름 으로 task 를 연다.",
                    inflight_safe_text(&miss.reason())
                )))
            }
        },
    };
    let registered: Vec<String> = registered_repo_names(&ctx.home)?.into_iter().collect();
    if let Err(invalid) = validate_task_name(&task, &registered, Os::CURRENT) {
        return Ok(refused(format!("[중단] {invalid} — `--task` 는 안전한 단일 이름이어야 하고 슬롯 예약패턴(`<repo>_<N>`)은 쓸 수 없다.")));
    }
    let breadcrumb = if request.breadcrumb { PRECOMPACT_BREADCRUMB } else { "" };
    let payload = format!("{breadcrumb}\n{}", build_checkpoint_entry(&task, request.trigger, &today_local(ctx.clock)?));
    let log = log_file(&ctx.home);
    let mut warnings = Vec::new();
    let outcome = log_write_lock(&log, || {
        if !is_file(&log).map_err(EngineError::from)? {
            return Err(missing_log(ctx, &log).into());
        }
        if request.trigger == CheckpointTrigger::Manual {
            append_log_locked(&log, &payload).map_err(EngineError::from)?;
            return Ok(CheckpointOutcome::Appended(task.clone()));
        }
        append_compaction(ctx, request, &task, &log, &payload, new_id, &mut warnings)
    })?;
    Ok(CheckpointReport { outcome, warnings })
}

/// 압축 갈래(log 잠금 안).
fn append_compaction(
    ctx: &Ctx,
    request: &CheckpointRequest,
    task: &str,
    log: &Path,
    payload: &str,
    new_id: &dyn Fn() -> Result<String, EngineError>,
    warnings: &mut Vec<String>,
) -> Result<CheckpointOutcome, PmError> {
    let resolved = resolve_compaction_boundary(&ctx.home, task, request.session_id, request.boundary_id, request.phase, new_id, warnings)?;
    let mut claimed_marker = None;
    let mut pending_to_clear = None;
    match &resolved {
        None => warnings.push("[pm-checkpoint] boundary/phase 식별자 없음 — dedup 없이 durable checkpoint를 기록합니다.".to_string()),
        Some((boundary, phase, pending)) => {
            let marker = compaction_marker_path(&ctx.home, task, request.session_id, boundary);
            let is_post = phase == POST_PHASE;
            match claim_compaction_checkpoint(&marker, phase, warnings) {
                CompactionClaim::Duplicate => {
                    if let (true, Some(pending)) = (is_post, pending) {
                        clear_implicit_boundary(pending, boundary, warnings);
                    }
                    return Ok(CheckpointOutcome::DedupSkip(task.to_string()));
                }
                CompactionClaim::Failed(cause) => {
                    warnings.push(format!("[pm-checkpoint] dedup 기록 I/O 실패 ({cause}) — durable checkpoint 기록은 계속합니다."))
                }
                CompactionClaim::Claimed => claimed_marker = Some(marker),
            }
            if is_post {
                pending_to_clear = pending.as_ref().map(|pending| (pending.clone(), boundary.clone()));
            }
        }
    }
    if let Err(error) = append_log_locked(log, payload) {
        return Err(undo_marker(EngineError::from(error), claimed_marker.as_deref()).into());
    }
    if let Some((pending, boundary)) = pending_to_clear {
        clear_implicit_boundary(&pending, &boundary, warnings);
    }
    Ok(CheckpointOutcome::Appended(task.to_string()))
}

/// 덧붙이기 실패 뒤 이번에 차지한 경계 표식을 되돌린다. 되돌리기도 실패하면 두 오류를 함께 적는다.
fn undo_marker(error: EngineError, marker: Option<&Path>) -> EngineError {
    let Some(marker) = marker else { return error };
    match std::fs::remove_file(marker) {
        Ok(()) => error,
        Err(undo) => {
            let undo = FsError::io(undo, marker);
            error.caused_by(format!("이번에 차지한 경계 표식을 되돌리지 못했습니다 ({}: {undo})", undo.type_name()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::{Clock, UtcInstant};
    use crate::compaction_store::IMPLICIT_BOUNDARY_PREFIX;
    use crate::worktree_pool::fake::{FakeGit, PoolHome};
    use pm_core::log_entries::split_entries;
    use std::cell::Cell;

    /// 2026-12-10T20:00:00Z 와 정한 오프셋(서울 12-11, UTC+14 12-11, UTC−11 12-10).
    struct At(i32);

    impl Clock for At {
        fn now(&self) -> UtcInstant {
            UtcInstant { secs: 1_796_932_800, micros: 0 }
        }
        fn local_offset(&self, _at: UtcInstant) -> Result<i32, EngineError> {
            Ok(self.0)
        }
    }

    const SEOUL: At = At(9 * 3600);
    const HEADER: &str = "# Project Log\n\n> 기록.\n\n";

    fn pm_home(log: Option<&str>) -> PoolHome {
        let home = PoolHome::new();
        if let Some(log) = log {
            let path = log_file(&home.home);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, log).unwrap();
        }
        home
    }

    fn tasks(home: &PoolHome, rows: &str) {
        std::fs::write(crate::paths::leases_file(&home.home), format!(r#"{{"leases": [], "tasks": {rows}}}"#)).unwrap();
    }

    fn compaction<'a>(task: Option<&'a str>, session: Option<&'a str>, boundary: Option<&'a str>, phase: Option<CompactionPhase>) -> CheckpointRequest<'a> {
        CheckpointRequest { task, session_id: session, trigger: CheckpointTrigger::Compaction, boundary_id: boundary, phase, breadcrumb: false }
    }

    fn ids() -> impl Fn() -> Result<String, EngineError> {
        let next = Cell::new(0);
        move || {
            next.set(next.get() + 1);
            Ok(format!("{IMPLICIT_BOUNDARY_PREFIX}20261210T200000.00000{}Z-{:032x}", next.get(), next.get()))
        }
    }

    fn run(home: &PoolHome, request: &CheckpointRequest) -> Result<CheckpointReport, PmError> {
        let git = FakeGit::new();
        append_checkpoint(&home.ctx_with_clock(&git, &SEOUL), request, &ids())
    }

    fn log(home: &PoolHome) -> String {
        std::fs::read_to_string(log_file(&home.home)).unwrap()
    }

    fn markers(home: &PoolHome) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(home.home.local_dir.join("ctx-stop")) else { return Vec::new() };
        let mut names: Vec<String> = entries.map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    /// `test_t0953_compaction_checkpoint_uses_session_task_with_three_open_tasks` — 세션 ID 로 그 세션 task 에, 경계당 한 건, breadcrumb.
    #[test]
    fn compaction_checkpoint_uses_session_task_with_three_open_tasks() {
        let home = pm_home(Some(HEADER));
        tasks(&home, r#"[{"name": "main", "session": "s-main"}, {"name": "hermes", "session": "s-hermes"}, {"name": "guard-check", "session": "ses_guard"}]"#);
        let request = CheckpointRequest { breadcrumb: true, ..compaction(None, Some("s-main"), Some("claude-s-main-1"), None) };
        let report = run(&home, &request).unwrap();
        assert_eq!(report, CheckpointReport { outcome: CheckpointOutcome::Appended("main".into()), warnings: vec![] });
        assert_eq!(
            log(&home),
            format!("{HEADER}{PRECOMPACT_BREADCRUMB}\n## [2026-12-11] checkpoint | (task:main) — compaction\n\n- 구간: <직전 기록 경계 이후>\n- 서사: <PM 손>\n")
        );
        assert_eq!(markers(&home), ["compact-checkpoint.s-main.claude-s-main-1"]);
        let marker = home.home.local_dir.join("ctx-stop").join("compact-checkpoint.s-main.claude-s-main-1");
        assert_eq!(std::fs::read_to_string(marker).unwrap(), "compaction checkpoint claimed\nphase=unspecified\n");
        let before = log(&home);
        assert_eq!(run(&home, &request).unwrap().outcome, CheckpointOutcome::DedupSkip("main".into()));
        assert_eq!(log(&home), before);
    }

    /// `test_t0953_checkpoint_unresolved_session_fails_loud` (펼침 3) — 거절 글 한 줄, log·표식 그대로.
    #[test]
    fn checkpoint_unresolved_session_fails_loud() {
        let cases = [
            (None, "세션 ID 없음"),
            (Some("s-zzz"), "이 세션이 연 task 없음 (세션 s-zzz)"),
            (Some("s-main"), "이 세션이 연 task 여럿 (세션 s-main: main, x)"),
        ];
        for (session, reason) in cases {
            let home = pm_home(Some(HEADER));
            tasks(&home, r#"[{"name": "main", "session": "s-main"}, {"name": "x", "session": "s-main"}]"#);
            if session == Some("s-zzz") {
                tasks(&home, r#"[{"name": "main", "session": "s-main"}]"#);
            }
            std::fs::create_dir_all(home.home.local_dir.join("tasks").join("main")).unwrap();
            let report = run(&home, &compaction(None, session, Some("b-1"), None)).unwrap();
            let CheckpointOutcome::Refused(message) = report.outcome else { panic!("{report:?}") };
            assert_eq!(message, format!("[중단] checkpoint 세션 task 미해소: {reason}. --task 이름 을 주거나 이 세션에서 pm bootstrap --task 이름 으로 task 를 연다."));
            assert_eq!(log(&home), HEADER);
            assert!(!home.home.local_dir.join("ctx-stop").exists());
        }
    }

    /// `--task` 가 이기고 세션은 범위 키에만 쓴다. 공백뿐인 세션은 `task-<이름>` 범위.
    #[test]
    fn explicit_task_wins_and_session_only_scopes() {
        let home = pm_home(Some(HEADER));
        assert_eq!(run(&home, &compaction(Some("t1"), Some("  "), Some("b10"), None)).unwrap().outcome, CheckpointOutcome::Appended("t1".into()));
        assert_eq!(run(&home, &compaction(Some("t1"), Some("other"), Some("b10"), None)).unwrap().outcome, CheckpointOutcome::Appended("t1".into()));
        assert_eq!(markers(&home), ["compact-checkpoint.other.b10", "compact-checkpoint.task-t1.b10"]);
        let invalid = run(&home, &compaction(Some("a b"), None, Some("b"), None)).unwrap().outcome;
        assert!(matches!(invalid, CheckpointOutcome::Refused(ref message) if message.starts_with("[중단] 부적합 task 명 'a b'")), "{invalid:?}");
    }

    /// `test_cmd_checkpoint_compaction_appends_at_most_one_entry_per_boundary`.
    #[test]
    fn compaction_appends_at_most_one_entry_per_boundary() {
        let home = pm_home(Some(HEADER));
        let request = compaction(Some("main"), Some("session-1"), Some("boundary-1"), Some(CompactionPhase::Pre));
        run(&home, &request).unwrap();
        run(&home, &request).unwrap();
        assert_eq!(split_entries(&log(&home)).1.len(), 1);
    }

    /// `test_cmd_checkpoint_phase_fallback_pairs_pre_post_and_allows_next_boundary`·`…implicit_boundaries_preserve_two_overlapping_sessions`
    /// 합침 — 경계 없는 pre·pre·post·post 는 두 건, 대기 기록은 남지 않는다. 그 뒤 pre 는 새 경계.
    #[test]
    fn phase_fallback_pairs_pre_post() {
        let home = pm_home(Some(HEADER));
        let git = FakeGit::new();
        let ctx = home.ctx_with_clock(&git, &SEOUL);
        let new_id = ids();
        let ask = |phase| append_checkpoint(&ctx, &compaction(Some("main"), None, None, Some(phase)), &new_id).unwrap().outcome;
        assert_eq!(ask(CompactionPhase::Pre), CheckpointOutcome::Appended("main".into()));
        assert_eq!(ask(CompactionPhase::Pre), CheckpointOutcome::Appended("main".into()));
        assert_eq!(ask(CompactionPhase::Post), CheckpointOutcome::DedupSkip("main".into()));
        assert_eq!(ask(CompactionPhase::Post), CheckpointOutcome::DedupSkip("main".into()));
        assert_eq!(split_entries(&log(&home)).1.len(), 2);
        assert!(markers(&home).iter().all(|name| name.starts_with("compact-checkpoint.task-main.")) && markers(&home).len() == 2);
        assert_eq!(ask(CompactionPhase::Post), CheckpointOutcome::Appended("main".into()), "대기 없는 post 는 새 경계");
        assert_eq!(split_entries(&log(&home)).1.len(), 3);
    }

    /// `test_implicit_compaction_boundary_is_not_reused_after_log_archive` 바꿔 옮김 — log 를 비워도(archive 뒤 꼴) 새 경계는 옛 표식과
    /// 겹치지 않는다(경계 ID 가 log 글에 기대지 않는다).
    #[test]
    fn implicit_boundary_is_not_reused_after_log_reset() {
        let home = pm_home(Some(HEADER));
        let git = FakeGit::new();
        let ctx = home.ctx_with_clock(&git, &SEOUL);
        let new_id = ids();
        let ask = |phase| append_checkpoint(&ctx, &compaction(Some("main"), Some("session-archive"), None, Some(phase)), &new_id).unwrap().outcome;
        ask(CompactionPhase::Pre);
        ask(CompactionPhase::Post);
        std::fs::write(log_file(&home.home), HEADER).unwrap();
        assert_eq!(ask(CompactionPhase::Pre), CheckpointOutcome::Appended("main".into()));
        ask(CompactionPhase::Post);
        assert_eq!(markers(&home).len(), 2);
        assert_eq!(split_entries(&log(&home)).1.len(), 1);
    }

    /// `test_cmd_checkpoint_dedup_io_failure_warns_but_appends` 바꿔 옮김 — 주입 대신 `ctx-stop` 자리를 파일로. 원인을 담은 경고 뒤
    /// 덧붙인다(D1 을 고침, Python 은 건너뛴다).
    #[test]
    fn dedup_io_failure_warns_but_appends() {
        let home = pm_home(Some(HEADER));
        std::fs::write(home.home.local_dir.join("ctx-stop"), "x").unwrap();
        for (boundary, phase) in [(Some("boundary-io-failure"), Some(CompactionPhase::Post)), (None, Some(CompactionPhase::Pre)), (None, Some(CompactionPhase::Post))] {
            let report = run(&home, &compaction(Some("main"), Some("session-1"), boundary, phase)).unwrap();
            assert_eq!(report.outcome, CheckpointOutcome::Appended("main".into()));
            let last = report.warnings.last().unwrap();
            assert!(last.starts_with("[pm-checkpoint] dedup 기록 I/O 실패 (") && last.ends_with(") — durable checkpoint 기록은 계속합니다."), "{:?}", report.warnings);
        }
        assert_eq!(split_entries(&log(&home)).1.len(), 3);
        assert_eq!(std::fs::read_to_string(home.home.local_dir.join("ctx-stop")).unwrap(), "x");
    }

    /// 경계도 phase 도 없으면 경고 뒤 표식 없이 덧붙인다. 공백 경계도 같다. manual 은 경계·phase 를 보지 않는다.
    #[test]
    fn no_boundary_warns_and_manual_ignores_boundary() {
        let home = pm_home(Some(HEADER));
        for boundary in [None, Some("  ")] {
            let report = run(&home, &compaction(Some("t1"), Some("sess-c"), boundary, None)).unwrap();
            assert_eq!(report.warnings, ["[pm-checkpoint] boundary/phase 식별자 없음 — dedup 없이 durable checkpoint를 기록합니다."]);
        }
        let manual = CheckpointRequest { trigger: CheckpointTrigger::Manual, breadcrumb: true, ..compaction(Some("t1"), Some("s"), Some("b"), Some(CompactionPhase::Pre)) };
        assert_eq!(run(&home, &manual).unwrap(), CheckpointReport { outcome: CheckpointOutcome::Appended("t1".into()), warnings: vec![] });
        assert!(markers(&home).is_empty());
        assert!(log(&home).ends_with(&format!("{PRECOMPACT_BREADCRUMB}\n## [2026-12-11] checkpoint | (task:t1) — manual\n\n- 구간: <직전 기록 경계 이후>\n- 서사: <PM 손>\n")));
    }

    /// `current.md` 가 없으면 엔진 오류이고 표식도 대기 기록도 쓰지 않는다.
    #[test]
    fn missing_log_writes_nothing() {
        let home = pm_home(None);
        let error = run(&home, &compaction(Some("main"), Some("s"), None, Some(CompactionPhase::Pre))).unwrap_err();
        let PmError::Engine(error) = error else { panic!() };
        assert_eq!((error.kind.as_str(), error.detail.contains("기록 파일 없음: ")), ("FileNotFoundError", true));
        assert!(!home.home.local_dir.join("ctx-stop").exists());
    }

    /// UTF-8 아닌 log 에도 압축 checkpoint 를 덧붙인다 — 읽지 않는다(D5 를 고침).
    #[test]
    fn compaction_does_not_read_non_utf8_log() {
        let home = pm_home(None);
        let path = log_file(&home.home);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"# Log\n\xff\n").unwrap();
        assert_eq!(run(&home, &compaction(Some("main"), Some("s"), Some("b"), None)).unwrap().outcome, CheckpointOutcome::Appended("main".into()));
        let expected = [&b"# Log\n\xff\n\n"[..], "## [2026-12-11] checkpoint | (task:main) — compaction".as_bytes()].concat();
        assert!(std::fs::read(&path).unwrap().starts_with(&expected));
    }

    /// 덧붙이기가 실패하면 이번에 차지한 경계 표식을 되돌리고 엔진 오류(log 자리를 지울 수 없는 파일로 — Unix 는 읽기 전용 폴더 대신
    /// 쓰기 권한 없는 파일).
    #[cfg(unix)]
    #[test]
    fn append_failure_rolls_back_marker() {
        use std::os::unix::fs::PermissionsExt;
        let home = pm_home(Some(HEADER));
        let path = log_file(&home.home);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
        if std::fs::OpenOptions::new().append(true).open(&path).is_ok() {
            return; // 관리자 권한에서는 권한 거절을 만들 수 없다.
        }
        let error = run(&home, &compaction(Some("main"), Some("s"), Some("b-1"), Some(CompactionPhase::Post)));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(matches!(error, Err(PmError::Engine(ref e)) if e.kind == "PermissionError"), "{error:?}");
        assert!(markers(&home).is_empty(), "{:?}", markers(&home));
        assert_eq!(log(&home), HEADER);
        assert_eq!(run(&home, &compaction(Some("main"), Some("s"), Some("b-1"), Some(CompactionPhase::Post))).unwrap().outcome, CheckpointOutcome::Appended("main".into()));
    }

    /// 날짜는 그 시계의 현지 날짜 — UTC+14 와 UTC−11 은 같은 순간에 다른 날이다.
    #[test]
    fn checkpoint_date_is_local_date_of_the_clock() {
        for (clock, date) in [(At(14 * 3600), "2026-12-11"), (At(-11 * 3600), "2026-12-10")] {
            let home = pm_home(Some(HEADER));
            let git = FakeGit::new();
            append_checkpoint(&home.ctx_with_clock(&git, &clock), &compaction(Some("t"), None, Some("b"), None), &ids()).unwrap();
            assert!(log(&home).contains(&format!("## [{date}] checkpoint | (task:t) — compaction")), "{date}");
        }
    }
}
