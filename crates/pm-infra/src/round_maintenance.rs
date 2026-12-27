//! section-add·tier·design 대상 찾기, 라운드·티어 쓰기 뒤의 공유, discard 의 라운드 대기 안내 (Python `app/round_maintenance.py`).

use crate::out::Out;
use crate::paths::tickets_dir;
use crate::stores::{load_rounds, RoundsLoadError};
use crate::ticket_store::{find_ticket_for_mutation, load_cluster, load_ticket_soft, FindTicketError};
use pm_core::cluster_rules::ticket_cluster;
use pm_pycompat::pyyaml::Value;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::home::Home;
use pm_core::review::INTERNAL_REVIEW_ROLE;
use std::path::{Path, PathBuf};

/// 라운드 자리를 예약하는 명령 이름.
const SECTION_ADD: &str = "section-add";

/// `_active_ticket_path(home, tid, action, role=)` — section-add·tier·design 대상 찾기. (상태, 경로) 또는 거절 종료(없음 2, 상태 밖 1).
/// open/claimed 는 공통이고, `design` 은 draft 도, `section-add` 는 draft×architect 를 연다. `section-add` 는 묶음에 든
/// 티켓을 거절한다(라운드는 맡길 때 만든다).
pub fn active_ticket_path(
    home: &Home,
    tid: &str,
    action: &str,
    role: Option<&str>,
    out: &Out,
) -> Result<Result<(String, PathBuf), Exit>, EngineError> {
    let (status, path) = match find_ticket_for_mutation(home, tid) {
        Ok(found) => found,
        Err(FindTicketError::NotFound(message)) => {
            out.err_line(&message);
            return Ok(Err(Exit::UsageError));
        }
        Err(FindTicketError::Duplicate(message)) => {
            out.err_line(&message);
            return Ok(Err(Exit::Rejected));
        }
        Err(FindTicketError::Engine(error)) => return Err(error),
    };
    let draft_architect = action == SECTION_ADD && status == "draft" && role == Some("architect");
    let draft_design = action == "design" && status == "draft";
    if status != "open" && status != "claimed" && !draft_architect && !draft_design {
        let allowed = match action {
            SECTION_ADD => "open/claimed 티켓 또는 draft×architect",
            "design" => "open/claimed/draft 티켓",
            _ => "open/claimed 티켓",
        };
        out.err_line(&format!("cannot {action} {tid}: currently in {status}/ ({allowed}만 허용)"));
        return Ok(Err(Exit::Rejected));
    }
    if action == SECTION_ADD {
        if let Some(cluster) = section_add_owning_cluster(home, tid, &path, out)? {
            let role = role.unwrap_or("<역할>");
            let target = if role == INTERNAL_REVIEW_ROLE { cluster.as_str() } else { tid };
            out.err_line(&format!("cannot section-add {tid}: 묶음 {cluster} 의 티켓이라 라운드는 맡길 때 만든다. `pm session assign {role} {target} '<글>'`"));
            return Ok(Err(Exit::Rejected));
        }
    }
    Ok(Ok((status, path)))
}

/// `_section_add_owning_cluster(home, tid, path)` — 그 티켓의 라운드 수열을 소유하는 묶음 기록 id(없으면 None). 명세는 무른 읽기
/// (손상은 경고 뒤 크기 1 묶음)로 본다.
pub fn section_add_owning_cluster(home: &Home, tid: &str, path: &Path, out: &Out) -> Result<Option<String>, EngineError> {
    let fm = load_ticket_soft(home, path, out).map(|(fm, _)| fm);
    let mapping = fm.filter(|fm| matches!(fm, Value::Map(_)));
    let cluster = ticket_cluster(tid, mapping.as_ref())?;
    Ok(load_cluster(home, &cluster, out)?.map(|_| cluster))
}

/// `_discard_round_pending_notice(home, tid)` — 내지 않은 라운드가 있으면 표준 오류에 안내 한 줄(막지 않는다).
pub fn discard_round_pending_notice(home: &Home, out: &Out, tid: &str) -> Result<(), PmError> {
    let rounds = match load_rounds(&tickets_dir(home), tid) {
        Ok(rounds) => rounds,
        Err(RoundsLoadError::Rounds(error)) => return Err(EngineError::new("RoundsError", error.0).into()),
        Err(RoundsLoadError::Engine(error)) => return Err(error.into()),
    };
    let pending: Vec<_> = rounds.iter().filter(|round| round.pending).collect();
    let Some(first) = pending.first() else { return Ok(()) };
    out.err_line(&format!("ⓘ  내지 않은 라운드 {}건({}). 맡은 세션은 `pm session list` 로 본다", pending.len(), first.file_name));
    Ok(())
}
