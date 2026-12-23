//! 역할 세션의 쓰기와 명령 판정, 고치는 중인 파일의 표시 (ADR-0116, ADR-0117).
//!
//! 허용 목록으로 판정한다. 표에 없는 자리와 명령은 막힌다. 거절 글은 모델이 할 일을 담으므로 멈춤 지시를 덧붙이지 않는다.

use super::Guard;
use crate::ctx::Ctx;
use crate::fs::is_dir;
use crate::git::BOARD_GIT_TIMEOUT;
use crate::git_scope::scope_relpath;
use crate::paths::{resolve_lenient, slot_path, tickets_dir, work_dir};
use crate::pool_store::{edit_records, Records};
use crate::verification::resolve;
use pm_core::exit::{EngineError, PmError};
use pm_core::git_policy::{Identity, Judgment, Verdict};
use pm_core::home::Home;
use pm_core::session_rules::{command_access, parse_session_name, CommandAccess, SessionRole};
use pm_core::shell_read::ShellParseResult;
use pm_core::verify_rules::VerifyValue;
use pm_core::worktree_records::SessionRow;
use std::path::Path;

/// 쓰기 대상이 있는 자리.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    /// 슬롯의 파일. `key` 는 슬롯 뿌리 기준 상대 경로(`/` 구분, 링크를 푼 것)다.
    Slot { slot: String, key: String },
    Round { ticket: String, file: String },
    /// PM 홈의 그 밖의 파일(홈 기준 상대 경로).
    Home(String),
    Outside,
}

/// 절대 경로의 자리.
pub(crate) fn place_in(home: &Home, target: &Path) -> Result<Place, EngineError> {
    if let Some(rel) = scope_relpath(&work_dir(home), target)? {
        if let Some((name, key)) = rel.split_once('/') {
            return Ok(Place::Slot { slot: format!("work/{name}"), key: key.to_string() });
        }
    }
    if let Some(rel) = scope_relpath(&tickets_dir(home).join("rounds"), target)? {
        if let Some((ticket, file)) = rel.split_once('/').filter(|(_, file)| !file.contains('/')) {
            return Ok(Place::Round { ticket: ticket.to_string(), file: file.to_string() });
        }
    }
    Ok(scope_relpath(&home.root, target)?.map_or(Place::Outside, Place::Home))
}

pub(crate) fn place_of(guard: &Guard, target: &Path) -> Result<Place, EngineError> {
    let absolute = super::absolute_text(guard.ctx, guard.site, &super::display_text(target))?;
    place_in(&guard.ctx.home, &absolute)
}

/// 기록에 있는 세션 이름은 등록할 때 읽힌 것이다. 손으로 고쳐 읽을 수 없으면 가장 좁은 역할로 본다.
fn role_of(row: &SessionRow) -> SessionRole {
    parse_session_name(&row.name).map_or(SessionRole::Researcher, |name| name.role)
}

/// 7.2절의 표에서 `pm` 아닌 역할. 통과면 None.
pub(crate) fn write_refusal(row: &SessionRow, place: &Place) -> Option<String> {
    let ask = "고쳐야 하면 `pm session send pm '<부탁>'` 로 넘긴다";
    match place {
        Place::Outside => None,
        Place::Round { ticket, file } => {
            let round = format!("{ticket}/{file}");
            let mine = row.work.iter().any(|work| work.round.as_deref() == Some(round.as_str()));
            (!mine).then(|| format!("라운드 {round} 는 {} 가 맡은 것이 아니거나 이미 낸 것이다. {ask}", row.name))
        }
        Place::Home(rel) => Some(format!("PM 홈의 {rel} 는 {} 가 고칠 수 없다. {ask}", row.name)),
        Place::Slot { slot, .. } if role_of(row) != SessionRole::Developer => {
            Some(format!("{} 는 {slot} 의 파일을 고치지 않는다. 고칠 점은 맡은 라운드에 적는다. {ask}", row.name))
        }
        Place::Slot { slot, .. } => {
            let mine = row.work.iter().any(|work| work.slot.as_deref() == Some(slot.as_str()));
            (!mine).then(|| {
                format!(
                    "{slot} 에 맡은 일이 없어 고칠 수 없다. 사용자가 시킨 일이면 시킨 내용을 그대로 넘긴다:\n  pm session send pm '사용자 요청: <시킨 내용>'\n그리고 사용자에게 \"PM 이 맡기면 시작한다\" 고 알린다."
                )
            })
        }
    }
}

/// 다른 세션이 고치는 중인 파일의 거절 글.
pub fn editing_refusal(records: &Records, me: &SessionRow, key: &str, holder: u64) -> String {
    let (name, ticket) = match records.by_id(holder) {
        Some(row) => (row.name.clone(), row.work.first().map(|work| work.target().to_string()).filter(|target| !target.is_empty())),
        None => (format!("등록 번호 {holder}"), None),
    };
    let ticket = ticket.map(|ticket| format!(" ({ticket})")).unwrap_or_default();
    let mine = me.work.first().map(|work| format!("{} 에서 ", work.target())).unwrap_or_default();
    format!(
        "{key} 는 {name} 가 고치는 중이다{ticket}. 다른 파일부터 하거나 물어본다:\n  pm session send {name} '{mine}{key} 를 고쳐야 한다. 언제 커밋하나'"
    )
}

/// 표시할 파일. `seen` 은 판정할 때 본 다른 세션의 표시다(그 파일에 변경이 남지 않아 지나간 것).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditTarget {
    pub slot: String,
    pub key: String,
    pub seen: Option<u64>,
}

fn mark_on(records: &Records, slot: &str, key: &str) -> Option<u64> {
    let lease = records.leases.iter().find(|lease| lease.slot == slot)?;
    lease.editing.iter().find(|(path, _)| path == key).map(|(_, id)| *id)
}

/// 판정을 지난 파일들에 세션 `id` 의 표시를 한 번에 적는다. 잠금 안에서 다시 읽어, 지금 표시가 자기 것이거나 `seen` 과 같을 때만 적는다.
/// 판정 뒤에 다른 세션의 표시가 생긴 파일이 하나라도 있으면 아무것도 적지 않고 (파일, 그 세션)을 돌려준다.
pub fn mark_editing(home: &Home, id: u64, targets: &[EditTarget]) -> Result<Result<(), (String, u64)>, PmError> {
    edit_records(home, |records| {
        for target in targets {
            if let Some(now) = mark_on(records, &target.slot, &target.key).filter(|now| *now != id && Some(*now) != target.seen) {
                return Ok(Err((target.key.clone(), now)));
            }
        }
        for target in targets {
            let Some(lease) = records.leases.iter_mut().find(|lease| lease.slot == target.slot) else { continue };
            match lease.editing.iter_mut().find(|(path, _)| *path == target.key) {
                Some((_, holder)) => *holder = id,
                None => lease.editing.push((target.key.clone(), id)),
            }
        }
        Ok(Ok(()))
    })
}

/// 그 파일에 커밋하지 않은 변경이 있는가. 안쪽 저장소의 파일은 그 저장소에 묻는다(있는 가장 가까운 폴더에서 부른다).
fn has_changes(ctx: &Ctx, path: &Path) -> Result<bool, EngineError> {
    let mut folder = path.parent().unwrap_or(path);
    while !is_dir(folder)? {
        match folder.parent() {
            Some(parent) => folder = parent,
            None => break,
        }
    }
    let Some(rel) = scope_relpath(folder, path)? else { return Ok(false) };
    let args = ["--literal-pathspecs", "status", "--porcelain", "-z", "--untracked-files=all", "--", &rel];
    let output = ctx.git.run(folder, &args, &[], Some(BOARD_GIT_TIMEOUT)).map_err(EngineError::from)?;
    if output.code != 0 {
        return Err(EngineError::new("명령 실패", format!("git status 종료 {}: {}", output.code, output.stderr.trim())));
    }
    Ok(!output.stdout.is_empty())
}

/// 등록된 세션 `row` 가 슬롯 파일 `key` 를 고쳐도 되는지 표시로 본다. 다른 세션의 표시는 그 파일에 변경이 남았을 때만 막는다.
pub fn edit_target(ctx: &Ctx, records: &Records, row: &SessionRow, slot: &str, key: &str) -> Result<Result<EditTarget, String>, EngineError> {
    let seen = mark_on(records, slot, key).filter(|holder| *holder != row.id && records.by_id(*holder).is_some());
    if let Some(holder) = seen {
        if has_changes(ctx, &resolve_lenient(&slot_path(&ctx.home, slot))?.join(key))? {
            return Ok(Err(editing_refusal(records, row, key, holder)));
        }
    }
    Ok(Ok(EditTarget { slot: slot.to_string(), key: key.to_string(), seen: mark_on(records, slot, key).filter(|holder| *holder != row.id) }))
}

/// 역할 세션이 부를 수 없는 `pm` 명령의 거절 글. `pm` 의 진입과 검사 훅이 함께 부른다.
pub fn command_refusal(row: &SessionRow, args: &[String]) -> Option<String> {
    if row.is_pm() {
        return None;
    }
    match command_access(args) {
        CommandAccess::Allowed => None,
        CommandAccess::QaOnly if role_of(row) == SessionRole::Qa => None,
        _ => Some(format!("이 명령은 PM 의 일이다 ({} 세션에서 부를 수 없다). `pm session send pm '<부탁>'` 로 부탁한다", row.name)),
    }
}

/// 역할 판정의 거부. 멈춤 지시를 붙이지 않은 글 그대로다.
pub(crate) fn role_denial(reason: String) -> Judgment {
    Judgment { verdict: Verdict::Deny, cwd_identity: Identity::NonRepo, destructive: true, case: None, reason }
}

impl Guard<'_> {
    /// 역할 세션의 셸 명령 — 막을 `pm` 명령이나, Reviewer 가 글자 그대로 부른 저장소 검증 명령.
    pub(crate) fn role_command_denial(&self, row: &SessionRow, parsed: &ShellParseResult, command: &str) -> Result<Option<Judgment>, EngineError> {
        let refused = parsed
            .engine_invocations
            .iter()
            .filter(|call| call.target_repo_certain)
            .find_map(|call| command_refusal(row, call.argv.get(1..).unwrap_or(&[])));
        if let Some(reason) = refused {
            return Ok(Some(role_denial(reason)));
        }
        if role_of(row) != SessionRole::CodeReviewer {
            return Ok(None);
        }
        for slot in row.work.iter().filter_map(|work| work.slot.as_deref()) {
            let Some(lease) = crate::pool_store::read_records(&self.ctx.home)?.leases.into_iter().find(|lease| lease.slot == slot) else { continue };
            let resolved = resolve(self.ctx, &lease.repo, Some(slot)).map_err(super::slot_op_engine)?;
            if matches!(&resolved.value, Some(VerifyValue::Command(verify)) if verify.trim() == command.trim()) {
                return Ok(Some(role_denial(
                    "저장소의 검증 명령은 리뷰에서 다시 돌리지 않는다. 기록된 결과를 본다: `pm board regression check`".to_string(),
                )));
            }
        }
        Ok(None)
    }
}
