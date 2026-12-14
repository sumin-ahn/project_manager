//! 핸드오프 log 항목 쓰기 (Python `app/handoff_log.py`). 같은 차수 판정과 덧붙이기·교체를 log 잠금 한 구간에서 한다.
//!
//! log 는 글자 그대로 읽는다(CRLF 보존). log 가 없으면 만들지 않고 엔진 오류다(설계 D7, Python 은 새로 만든다). 잠금 밖 판정
//! (`preview_handoff_log_change`)은 계획 단계의 막는 조건 확인과 미리보기용이고, 실제 쓰기는 잠금 안에서 다시 읽어 다시 판정한다.

use crate::fs::{is_absent, read_text_keep_newlines, FsError};
use crate::log_store::{append_log_locked, log_write_lock, replace_atomic};
use crate::paths::{log_file, rel_to_repo};
use pm_core::exit::{EngineError, PmError};
use pm_core::handoff_text::{prepare_handoff_log_change, DirtyAckStampError, HandoffLogChange};
use pm_core::home::Home;
use std::path::Path;

/// log 판정 입력.
pub struct LogPlanInput<'a> {
    pub session_num: u64,
    pub date: &'a str,
    pub task: &'a str,
    pub dirty_ack_note: Option<&'a str>,
    pub verify_line: &'a str,
}

/// log 판정 결과 — 같은 차수 갱신인가, 미리보기 글(덧붙일 뼈대 또는 고친 기록 목록 구획과 검증 줄), 같은 차수 판정 실패 경고.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogCommit {
    pub same_session_rerun: bool,
    pub preview: String,
    pub warning: Option<String>,
}

/// log 글. 없으면 `FileNotFoundError: 기록 파일 없음: <홈 기준 경로>`, 그 밖 읽기 실패·UTF-8 아님은 그 엔진 오류.
fn read_log(home: &Home, path: &Path) -> Result<String, EngineError> {
    match read_text_keep_newlines(path) {
        Ok(text) => Ok(text),
        Err(FsError::Io { error, .. }) if is_absent(&error) => {
            Err(EngineError::new("FileNotFoundError", format!("기록 파일 없음: {}", rel_to_repo(home, path))))
        }
        Err(error) => Err(error.into()),
    }
}

/// 판정 결과의 미리보기 값.
fn commit_of(change: &HandoffLogChange) -> LogCommit {
    match change {
        HandoffLogChange::Update { preview, .. } => LogCommit { same_session_rerun: true, preview: preview.clone(), warning: None },
        HandoffLogChange::Append { preview, warning, .. } => {
            LogCommit { same_session_rerun: false, preview: preview.clone(), warning: warning.clone() }
        }
    }
}

fn judge(log_text: &str, input: &LogPlanInput) -> Result<HandoffLogChange, DirtyAckStampError> {
    prepare_handoff_log_change(log_text, input.session_num, input.date, input.task, input.dirty_ack_note, input.verify_line)
}

/// 잠금 없이 판정만 한다(계획 단계·미리보기). 바깥 `Err` 는 log 읽기 실패, 안쪽 `Err` 는 ack 사유를 적을 자리가 없음.
pub fn preview_handoff_log_change(home: &Home, input: &LogPlanInput) -> Result<Result<LogCommit, DirtyAckStampError>, PmError> {
    let text = read_log(home, &log_file(home))?;
    Ok(judge(&text, input).map(|change| commit_of(&change)))
}

/// log 잠금 안에서 다시 읽고 판정해 같은 차수면 교체(`replace_atomic`), 아니면 덧붙이기(`append_log_locked`).
pub fn commit_handoff_log_change(home: &Home, input: &LogPlanInput) -> Result<Result<LogCommit, DirtyAckStampError>, PmError> {
    let path = log_file(home);
    log_write_lock(&path, || {
        let text = read_log(home, &path)?;
        let change = match judge(&text, input) {
            Ok(change) => change,
            Err(error) => return Ok(Err(error)),
        };
        let commit = commit_of(&change);
        match change {
            HandoffLogChange::Update { log_text, .. } => replace_atomic(&path, &log_text).map_err(EngineError::from)?,
            HandoffLogChange::Append { text, .. } => append_log_locked(&path, &text).map_err(EngineError::from)?,
        }
        Ok(Ok(commit))
    })
}

#[cfg(test)]
mod tests {
    //! Python `test_pm_handoff.py` 의 log 쓰기 시험 4함수(설계 18.2절): 판정과 쓰기가 한 잠금 구간, 동시 첫 실행에서 항목 하나,
    //! 같은 차수 갱신의 CRLF 바이트 둘.
    use super::*;
    use crate::log_store::log_lock_path;
    use crate::paths::home_at;
    use crate::tempdir::TempDir;
    use std::sync::{Arc, Barrier};

    const VERIFY: &str = "- 검증: 바뀐 슬롯 없음";

    fn home_with_log(dir: &TempDir, text: &str) -> Home {
        let root = dir.path().join("h");
        std::fs::create_dir_all(root.join(".project_manager/.local")).unwrap();
        std::fs::create_dir_all(root.join(".project_manager/wiki/log")).unwrap();
        let home = home_at(&root, None, None).unwrap();
        std::fs::write(log_file(&home), text).unwrap();
        home
    }

    fn input<'a>(session_num: u64, task: &'a str, note: Option<&'a str>) -> LogPlanInput<'a> {
        LogPlanInput { session_num, date: "2026-12-11", task, dirty_ack_note: note, verify_line: VERIFY }
    }

    fn log_text(home: &Home) -> Vec<u8> {
        std::fs::read(log_file(home)).unwrap()
    }

    /// `test_log_plan_and_append_share_one_lock_critical_section` 바꿔 옮김 — 다른 스레드가 log 잠금을 쥔 동안 쓰기는 기다리고,
    /// 그 스레드가 잠금 안에서 덧붙인 항목을 다시 읽어 판정한다(같은 차수 갱신이 된다).
    #[test]
    fn log_plan_and_append_share_one_lock_critical_section() {
        let dir = TempDir::new();
        let home = home_with_log(&dir, "# Log\n");
        let path = log_file(&home);
        let entered = Arc::new(Barrier::new(2));
        let holder = {
            let (path, entered) = (path.clone(), Arc::clone(&entered));
            let skeleton = format!("\n{}", pm_core::handoff_text::build_handoff_log_skeleton(1, "2026-12-11", "", "t1", None, VERIFY));
            std::thread::spawn(move || {
                log_write_lock(&path, || {
                    entered.wait();
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    append_log_locked(&path, &skeleton).map_err(EngineError::from)?;
                    Ok(())
                })
                .unwrap();
            })
        };
        entered.wait();
        let commit = commit_handoff_log_change(&home, &input(1, "t1", None)).unwrap().unwrap();
        holder.join().unwrap();
        assert!(commit.same_session_rerun, "잠금을 기다린 뒤 최신 log 로 판정한다");
        assert_eq!(String::from_utf8(log_text(&home)).unwrap().matches("handoff | PM 1차 (task:t1)").count(), 1);
        assert!(log_lock_path(&path).is_file());
    }

    /// `test_concurrent_first_log_commits_cross_barrier_leave_one_entry`.
    #[test]
    fn concurrent_first_log_commits_cross_barrier_leave_one_entry() {
        let dir = TempDir::new();
        let home = home_with_log(&dir, "# Log\n");
        let start = Arc::new(Barrier::new(4));
        let workers: Vec<_> = (0..4)
            .map(|_| {
                let (home, start) = (home.clone(), Arc::clone(&start));
                std::thread::spawn(move || {
                    start.wait();
                    commit_handoff_log_change(&home, &input(1, "t1", None)).unwrap().unwrap().same_session_rerun
                })
            })
            .collect();
        let reruns: Vec<bool> = workers.into_iter().map(|worker| worker.join().unwrap()).collect();
        assert_eq!(reruns.iter().filter(|rerun| !**rerun).count(), 1, "덧붙이기는 한 번뿐: {reruns:?}");
        assert_eq!(String::from_utf8(log_text(&home)).unwrap().matches("handoff | PM 1차").count(), 1);
    }

    /// `test_same_session_update_preserves_crlf_mixed_pm_body_bytes` — PM 이 쓴 본문(LF·CRLF 섞임)은 바이트 그대로, 기계 자리만 바뀐다.
    #[test]
    fn same_session_update_preserves_crlf_mixed_pm_body_bytes() {
        let body = "# Log\r\n\r\n## [2026-12-10] handoff | PM 1차 (task:t1) → 다음 PM 세션\r\n\r\n- 이 세션 기록 entries: (이 세션 기록 entry 없음)\r\n\
- 메타 학습: PM 이 쓴 줄\n- pending user intent: 손글 \r\n- 검증: 옛 줄\r\n- 회귀/incident: 없음\r\n## [2026-12-10] note | 뒤 항목\n본문\r\n";
        let dir = TempDir::new();
        let home = home_with_log(&dir, body);
        let commit = commit_handoff_log_change(&home, &input(1, "t1", None)).unwrap().unwrap();
        assert!(commit.same_session_rerun);
        let expected = body.replace("- 검증: 옛 줄\r\n", "- 검증: 바뀐 슬롯 없음\r\n");
        assert_eq!(String::from_utf8(log_text(&home)).unwrap(), expected);
    }

    /// `test_same_session_update_preserves_pure_crlf_machine_boundary` — 순수 CRLF 항목에 ack 줄을 넣어도 경계 줄 끝이 CRLF 다.
    #[test]
    fn same_session_update_preserves_pure_crlf_machine_boundary() {
        let body = "## [2026-12-10] handoff | PM 2차 (task:t1) → 다음 PM 세션\r\n\r\n- 이 세션 기록 entries: (이 세션 기록 entry 없음)\r\n\
- 메타 학습: 없음\r\n- 회귀/incident: <PM 손>\r\n";
        let dir = TempDir::new();
        let home = home_with_log(&dir, body);
        commit_handoff_log_change(&home, &input(2, "t1", Some("사유 (미커밋 1건 — `--ack-dirty` override)."))).unwrap().unwrap();
        let text = String::from_utf8(log_text(&home)).unwrap();
        assert!(!text.replace("\r\n", "").contains('\n'), "LF 만 남은 줄이 없다: {text:?}");
        assert!(text.contains("- 검증: 바뀐 슬롯 없음\r\n- incident (dirty-tree ack): 사유 (미커밋 1건 — `--ack-dirty` override).\r\n- 회귀/incident:"), "{text:?}");
    }
}
