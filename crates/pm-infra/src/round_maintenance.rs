//! section-add·tier·design 대상 찾기, 라운드·티어 쓰기 뒤의 공유, discard 의 라운드 대기 안내 (Python `app/round_maintenance.py`).

use crate::ctx::Ctx;
use crate::delegate_records::{path_parts, row_ticket_relative_dir, ticket_copy_records};
use crate::out::Out;
use crate::paths::{display, resolve_lenient, resolve_pm_home_for_repo, tickets_dir, PathError};
use crate::record_push::{push_record, Place, Planned};
use crate::stores::{load_rounds, RoundsLoadError};
use crate::ticket_store::{find_ticket_for_mutation, load_cluster, load_ticket_soft, FindTicketError};
use pm_core::cluster_rules::ticket_cluster;
use pm_pycompat::pyyaml::Value;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::home::Home;
use pm_core::round_rules::round_filename;
use pm_pycompat::pyjson::JValue;
use std::path::{Path, PathBuf};

/// 라운드 자리를 예약하는 명령 이름.
const SECTION_ADD: &str = "section-add";

/// `_ROUND_PENDING_UNCOLLECTED_QUERY`.
pub const ROUND_PENDING_UNCOLLECTED_QUERY: &str = "pm delegate ticket copies --uncollected";

/// `_active_ticket_path(home, tid, action, role=)` — section-add·tier·design 대상 찾기. (상태, 경로) 또는 거절 종료(없음 2, 상태 밖 1).
/// open/claimed 는 공통이고, `design` 은 draft 도, `section-add` 는 draft×architect 를 연다. `section-add` 는 묶음 기록이 라운드 수열을
/// 소유하는 티켓을 거절한다(라운드는 위임 준비가 연다).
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
            out.err_line(&format!(
                "cannot section-add {tid}: 묶음 기록 {cluster} 가 이 티켓의 라운드 수열을 소유한다 — 라운드는 위임 준비가 연다(고정 예산 판정)\n  · pm delegate ticket prepare --ticket {tid} --role {} --cwd <작업공간 절대경로>\n  · 이어 시키는 단계를 같은 순번에 다시 여는 인자는 그 명령의 --help 가 말한다.",
                role.unwrap_or("None")
            ));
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

/// 이미 board 에 쓴 글(라운드)을 그대로 올린다. 올리지 못하면 오류이고 글은 파일에 남는다. board 잠금 밖에서 부른다.
pub fn rounds_mutation_sync_paths(ctx: &Ctx, message: &str, paths: &[PathBuf]) -> Result<(), PmError> {
    let recorded = push_record(ctx, Place::Board, &mut |edits| {
        paths.iter().try_for_each(|path| edits.include(path))?;
        Ok(Planned::Go { message: message.to_string(), done: () })
    })?;
    recorded.map(|_| ()).map_err(|_| unreachable!("멈추지 않는 plan 이다"))
}

/// `_round_pending_abandon_command` — 이 대기 라운드의 돌려받지 않은 기록 행으로 만든 포기 명령. 맞는 행이 없거나 경로 꼴이
/// 다르면 None.
fn round_pending_abandon_command(
    home: &Home,
    out: &Out,
    tid: &str,
    ordinal: u64,
    role: &str,
) -> Result<Option<String>, PmError> {
    let owner = resolve_pm_home_for_repo(&home.root).map_err(path_error)?;
    let owner = resolve_lenient(&owner)?;
    let rows = ticket_copy_records(&owner, out, Some(tid), true).map_err(EngineError::from)?;
    let wanted = |row: &&JValue| {
        row.get("ordinal").and_then(JValue::as_int) == Some(i128::from(ordinal))
            && matches!(row.get("role"), Some(JValue::Str(text)) if text == role)
    };
    let Some(found) = rows.iter().find(wanted) else { return Ok(None) };
    let Some(JValue::Str(copy)) = found.get("copy") else { return Ok(None) };
    let file = round_filename(ordinal, role).map_err(|error| EngineError::new("RoundsError", error.0))?;
    let relative = row_ticket_relative_dir(found).join(file);
    let copy_parts = path_parts(Path::new(copy));
    let rel_parts = path_parts(&relative);
    if copy_parts.len() < rel_parts.len() || copy_parts[copy_parts.len() - rel_parts.len()..] != rel_parts[..] {
        return Ok(None);
    }
    let components: Vec<_> = Path::new(copy).components().filter(|c| !matches!(c, std::path::Component::CurDir)).collect();
    let copy_path: PathBuf = components.iter().collect();
    let cwd: PathBuf = components[..components.len() - rel_parts.len()].iter().collect();
    Ok(Some(format!(
        "pm delegate ticket abandon --copy {} --cwd {} --assume-dead",
        display(&copy_path),
        display(&cwd)
    )))
}

/// 소유 PM 홈 해소 실패 — Python 이 잡지 않는 예외(`TargetRepoResolutionError` 등)라 엔진 오류다.
fn path_error(error: PathError) -> PmError {
    let kind = error.type_name().to_string();
    match error {
        PathError::Engine(error) => error.into(),
        PathError::PmHome(inner) => EngineError::new(kind, inner.0).into(),
        PathError::TargetRepo(inner) => EngineError::new(kind, inner.0).into(),
    }
}

/// `_discard_round_pending_notice(home, tid)` — 돌려받지 않은 라운드가 있으면 표준 오류에 안내 한 줄(막지 않는다).
pub fn discard_round_pending_notice(home: &Home, out: &Out, tid: &str) -> Result<(), PmError> {
    let rounds = match load_rounds(&tickets_dir(home), tid) {
        Ok(rounds) => rounds,
        Err(RoundsLoadError::Rounds(error)) => return Err(EngineError::new("RoundsError", error.0).into()),
        Err(RoundsLoadError::Engine(error)) => return Err(error.into()),
    };
    let pending: Vec<_> = rounds.iter().filter(|round| round.pending).collect();
    let Some(first) = pending.first() else { return Ok(()) };
    let resolved = round_pending_abandon_command(home, out, tid, first.ordinal, &first.role)?;
    let prescription = resolved.as_deref().unwrap_or(ROUND_PENDING_UNCOLLECTED_QUERY);
    out.err_line(&format!("ⓘ  round-pending {}건({}) — 돌려받으려면 `{prescription}`", pending.len(), first.file_name));
    Ok(())
}
