//! 접두 명령 — `reid`, `prefix list`·`rename`·`strip`·`merge`·`delete` (Python `cli/board_prefix.py` 의 명령 몫).
//!
//! 고쳐 쓰기는 `pm_infra::relabel::prefix_relabel` 이 한다. 맵은 잠금 밖(dry-run, 승인 확인 전 미리 보기)과 잠금 안(적용)에서 각각
//! 새 스캔으로 만든다. 새 접두는 같은 값의 `--user-ack` 없이는 쓰이지 않고 잠금 안에서 다시 확인한다. `prefix delete` 는 등록부
//! 접두 칸만 비운다.

use crate::record::record;
use crate::board::read_home;
use crate::cli::{PrefixCommand, ReidArgs};
use pm_core::exit::{Exit, PmError};
use pm_core::prefix_rules::{
    detect_collisions, merge_append_map, merge_reorder_map, new_prefix_preview_notice, parse_prefix_arg, prefix_list_lines,
    rename_map, sample_with_ellipsis, validate_dst_prefix, IdMap, PrefixBucket, PrefixTicket, NO_PREFIX_LABEL, SAMPLE_LIMIT,
};
use pm_core::ticket_rules::{
    fold_key, is_valid_ticket_id, owner_session_fix, ticket_id_number, ticket_prefix, validate_prefix, STATUS_DIRS,
};
use pm_infra::areas_store::prefix_registered;
use pm_infra::ctx::Ctx;
use pm_infra::paths::tickets_dir;
use pm_infra::prefix_registry::{
    clear_prefix_cell, prefix_scan, prefix_target_snapshot, require_prefix_user_ack, revalidate_prefix_user_ack, ScannedTicket,
};
use pm_infra::record_push::{Place, Planned};
use pm_infra::relabel::{prefix_relabel, MapOutcome, RelabelPlan};
use pm_infra::ticket_access::ticket_ownership;
use pm_infra::ticket_store::{issued_id_from, load_ticket, load_ticket_soft, sorted_glob};
use pm_pycompat::pyfmt::py_repr_str;

pub(crate) fn cmd_prefix(ctx: &Ctx, command: &PrefixCommand) -> Result<Exit, PmError> {
    match command {
        PrefixCommand::List => cmd_prefix_list(ctx),
        PrefixCommand::Rename { src, dst, user_ack, dry_run } => cmd_prefix_rename(ctx, src, dst, user_ack.as_deref(), *dry_run),
        PrefixCommand::Strip { prefix, dry_run } => cmd_prefix_rename(ctx, prefix, NO_PREFIX_LABEL, None, *dry_run),
        PrefixCommand::Merge { sources, into, user_ack, reorder_chronological, dry_run } => {
            cmd_prefix_merge(ctx, sources, into, user_ack.as_deref(), *reorder_chronological, *dry_run)
        }
        PrefixCommand::Delete { prefix, dry_run } => cmd_prefix_delete(ctx, prefix, *dry_run),
    }
}

fn reject(text: String) -> PmError {
    PmError::Reject(text)
}

fn tickets(scanned: &[ScannedTicket]) -> Vec<PrefixTicket> {
    scanned.iter().map(|t| t.ticket.clone()).collect()
}

fn ids(scanned: &[ScannedTicket]) -> Vec<String> {
    scanned.iter().map(|t| t.ticket.id.clone()).collect()
}

// ── prefix list ─────────────────────────────────────────────────────────

/// `cmd_prefix_list` — 읽기 명령. 상태 폴더의 발행 ID 를 접두별로 모은다.
fn cmd_prefix_list(ctx: &Ctx) -> Result<Exit, PmError> {
    let home = read_home(&ctx.home, "prefix list", ctx.out)?;
    let mut buckets: Vec<PrefixBucket> = Vec::new();
    for status in STATUS_DIRS {
        for path in sorted_glob(&tickets_dir(&home).join(status), "T-*.md")? {
            let Some((fm, _)) = load_ticket_soft(&home, &path, ctx.out) else { continue };
            let Some(tid) = issued_id_from(&path, Some(&fm))? else { continue };
            let Some(num) = ticket_id_number(&tid)? else { continue };
            let prefix = ticket_prefix(&tid);
            match buckets.iter_mut().find(|(p, _)| *p == prefix) {
                Some((_, entries)) => entries.push((num, tid)),
                None => buckets.push((prefix, vec![(num, tid)])),
            }
        }
    }
    for line in prefix_list_lines(&buckets) {
        ctx.out.line(&line);
    }
    Ok(Exit::Success)
}

// ── prefix rename · strip ───────────────────────────────────────────────

/// 대상 접두의 판정 — `(정본, 새 접두인가)`. 무접두면 `(None, false)`.
fn target_snapshot(ctx: &Ctx, requested: Option<&str>, surface: &str) -> Result<(Option<String>, bool), PmError> {
    match requested {
        None => Ok((None, false)),
        Some(requested) => {
            let (canonical, is_new) = prefix_target_snapshot(&ctx.home, ctx.out, requested, surface)?;
            Ok((Some(canonical), is_new))
        }
    }
}

/// 충돌 견본 — 앞 다섯과 더 있으면 ` …`.
fn collision_sample(collisions: &[String]) -> String {
    sample_with_ellipsis(collisions)
}

/// `cmd_prefix_rename` — 번호를 둔 채 접두만 바꾼다(`strip` 은 대상 `none`).
fn cmd_prefix_rename(ctx: &Ctx, raw_src: &str, raw_dst: &str, user_ack: Option<&str>, dry_run: bool) -> Result<Exit, PmError> {
    const SURFACE: &str = "board prefix rename dst";
    let src = parse_prefix_arg(raw_src);
    let requested_dst = parse_prefix_arg(raw_dst);
    if src == requested_dst {
        return Err(reject(format!("[중단] src 와 dst 가 같다({raw_src} → {raw_dst}) — 변경 없음.")));
    }
    if let Some(reason) = validate_dst_prefix(raw_dst, requested_dst.as_deref()) {
        return Err(reject(format!("[중단] {reason}")));
    }
    let (snapshot_dst, dst_is_new) = target_snapshot(ctx, requested_dst.as_deref(), SURFACE)?;
    let mut dst = snapshot_dst;
    let build_map = |ctx: &Ctx, dst: Option<&str>| -> Result<MapOutcome, PmError> {
        let scanned = prefix_scan(&ctx.home, ctx.out, "prefix rename")?;
        let id_map = rename_map(src.as_deref(), dst, &tickets(&scanned));
        if id_map.is_empty() {
            ctx.out.line(&format!("prefix {raw_src} 에 해당하는 티켓이 없다 — 변경 없음."));
            return Ok(MapOutcome::Stop(Exit::Success));
        }
        let collisions = detect_collisions(&id_map, &ids(&scanned))?;
        if !collisions.is_empty() {
            return Err(reject(format!(
                "[중단] rename 충돌 — {raw_dst} 네임스페이스에 번호가 겹친다({}). 번호 유지 rename 불가. `pm board prefix merge {raw_src} --into {raw_dst}` 로 created 순 재번호 통합하라(append·무손실).",
                collision_sample(&collisions)
            )));
        }
        Ok(MapOutcome::Map(id_map))
    };
    let mut preview_notice = None;
    let mut approved: Option<String> = None;
    if dry_run {
        if dst_is_new {
            preview_notice = requested_dst.as_deref().map(new_prefix_preview_notice);
        }
    } else {
        // 바꿀 티켓이 있을 때만 승인을 묻는다(없으면 쓰기·승인 모두 없이 끝).
        if let MapOutcome::Stop(exit) = build_map(ctx, dst.as_deref())? {
            return Ok(exit);
        }
        if let Some(requested) = requested_dst.as_deref() {
            let canonical = require_prefix_user_ack(&ctx.home, ctx.out, requested, user_ack, SURFACE)?;
            dst = Some(canonical.clone());
            approved = Some(canonical);
        }
    }
    let check = |ctx: &Ctx, canonical: &str| -> Result<(), PmError> {
        let requested = requested_dst.as_deref().expect("승인한 대상 접두");
        revalidate_prefix_user_ack(&ctx.home, ctx.out, requested, user_ack, canonical, SURFACE).map(|_| ())
    };
    let pre_write = approved.as_deref().map(|canonical| move |ctx: &Ctx| check(ctx, canonical));
    let plan = RelabelPlan {
        op: "prefix rename".into(),
        label: format!("{raw_src} → {}", dst.as_deref().unwrap_or(NO_PREFIX_LABEL)),
        dry_run,
        preview_notice,
    };
    let dst_for_map = dst.clone();
    let mut locked_map = |ctx: &Ctx| build_map(ctx, dst_for_map.as_deref());
    prefix_relabel(ctx, &plan, &mut locked_map, pre_write.as_ref().map(|f| f as &dyn Fn(&Ctx) -> Result<(), PmError>))
}

// ── prefix merge ────────────────────────────────────────────────────────

/// `cmd_prefix_merge` — 원본 접두들을 created 순으로 대상에 다시 매긴다(기본은 대상 최대 번호 뒤, 선택으로 전체 다시 매기기).
fn cmd_prefix_merge(
    ctx: &Ctx,
    raw_sources: &[String],
    raw_into: &str,
    user_ack: Option<&str>,
    reorder: bool,
    dry_run: bool,
) -> Result<Exit, PmError> {
    const SURFACE: &str = "board prefix merge --into";
    let sources: Vec<Option<String>> = raw_sources.iter().map(|s| parse_prefix_arg(s)).collect();
    let requested_into = parse_prefix_arg(raw_into);
    if let Some(reason) = validate_dst_prefix(raw_into, requested_into.as_deref()) {
        return Err(reject(format!("[중단] {reason}")));
    }
    let (snapshot_into, into_is_new) = target_snapshot(ctx, requested_into.as_deref(), SURFACE)?;
    let mut into = snapshot_into;
    if sources.iter().any(|source| fold_key(source.as_deref()) == fold_key(into.as_deref())) {
        return Err(reject(format!("[중단] --into 대상({raw_into})이 source 목록에 있다 — 자기 자신에 merge 불가(대소문자 무관).")));
    }
    let build_map = |ctx: &Ctx, into: Option<&str>| -> Result<MapOutcome, PmError> {
        let scanned = prefix_scan(&ctx.home, ctx.out, "prefix merge")?;
        let set = tickets(&scanned);
        let id_map: IdMap = if reorder { merge_reorder_map(&sources, into, &set) } else { merge_append_map(&sources, into, &set) };
        if id_map.is_empty() {
            ctx.out.line("통합할 source 티켓이 없다 — 변경 없음.");
            return Ok(MapOutcome::Stop(Exit::Success));
        }
        let collisions = detect_collisions(&id_map, &ids(&scanned))?;
        if !collisions.is_empty() {
            return Err(reject(format!("[중단] merge 충돌(new ID 유일성 위배): {}. 적용하지 않음.", collision_sample(&collisions))));
        }
        Ok(MapOutcome::Map(id_map))
    };
    let mut preview_notice = None;
    let mut approved: Option<String> = None;
    if dry_run {
        if into_is_new {
            preview_notice = requested_into.as_deref().map(new_prefix_preview_notice);
        }
    } else {
        if let MapOutcome::Stop(exit) = build_map(ctx, into.as_deref())? {
            return Ok(exit);
        }
        if let Some(requested) = requested_into.as_deref() {
            let canonical = require_prefix_user_ack(&ctx.home, ctx.out, requested, user_ack, SURFACE)?;
            into = Some(canonical.clone());
            approved = Some(canonical);
        }
    }
    let check = |ctx: &Ctx, canonical: &str| -> Result<(), PmError> {
        let requested = requested_into.as_deref().expect("승인한 대상 접두");
        revalidate_prefix_user_ack(&ctx.home, ctx.out, requested, user_ack, canonical, SURFACE).map(|_| ())
    };
    let pre_write = approved.as_deref().map(|canonical| move |ctx: &Ctx| check(ctx, canonical));
    let mode = if reorder { "reorder" } else { "append" };
    let plan = RelabelPlan {
        op: "prefix merge".into(),
        label: format!("{} → {} [{mode}]", raw_sources.join("+"), into.as_deref().unwrap_or(NO_PREFIX_LABEL)),
        dry_run,
        preview_notice,
    };
    let into_for_map = into.clone();
    let mut locked_map = |ctx: &Ctx| build_map(ctx, into_for_map.as_deref());
    prefix_relabel(ctx, &plan, &mut locked_map, pre_write.as_ref().map(|f| f as &dyn Fn(&Ctx) -> Result<(), PmError>))
}

// ── prefix delete ───────────────────────────────────────────────────────

/// `cmd_prefix_delete` — 티켓이 없는(대소문자 접어 셈) 접두의 등록부 칸을 비운다.
fn cmd_prefix_delete(ctx: &Ctx, raw: &str, dry_run: bool) -> Result<Exit, PmError> {
    let Some(target) = parse_prefix_arg(raw) else {
        return Err(reject("[중단] none(무prefix) 네임스페이스는 delete 불가 — 기준 네임스페이스다.".into()));
    };
    if dry_run {
        if deletable(ctx, raw, &target)? {
            ctx.out.line(&format!(
                "[dry-run] prefix delete {raw} — 0 티켓·areas 등록 셀 비움 예정(행·repo 등록 보존). 쓰기 0 — 적용하려면 --dry-run 없이 재실행."
            ));
        }
        return Ok(Exit::Success);
    }
    record(ctx, Place::Board, &mut |ctx, edits| {
        if !deletable(ctx, raw, &target)? {
            return Ok(Planned::Stop(Exit::Success));
        }
        let cleared = clear_prefix_cell(edits, &ctx.home, &target)?;
        let done = format!("prefix {raw} — 0 티켓·areas 등록 셀 {cleared}행 비움(행·repo 등록 보존·무손실).");
        Ok(Planned::Go { message: format!("prefix delete {raw}"), done })
    })
}

/// 비울 칸이 있는가. 티켓이 있는 접두는 거절이고, 등록이 없으면 그 줄을 내고 거짓이다.
fn deletable(ctx: &Ctx, raw: &str, target: &str) -> Result<bool, PmError> {
    let target_key = fold_key(Some(target));
    let scanned = prefix_scan(&ctx.home, ctx.out, "prefix delete")?;
    let count = scanned.iter().filter(|t| fold_key(t.ticket.prefix.as_deref()) == target_key).count();
    if count > 0 {
        return Err(reject(format!(
            "[중단] prefix {raw} 에 티켓 {count}개 — delete 는 빈(0티켓) prefix 전용(무손실·물리삭제 없음). 개명은 `pm board prefix rename {raw} <B|none>`, 통합은 `pm board prefix merge {raw} --into <T|none>` 로. B/T가 새 라벨이면 1순위로 사용자에게 승인을 요청하고, 승인한 사용자만 대상값과 같은 `--user-ack <B|T>`를 붙인다(세션 자동 부착 금지)."
        )));
    }
    let registered = prefix_registered(&ctx.home, target)?;
    if !registered {
        ctx.out.line(&format!("prefix {raw} — 0 티켓·areas 등록 없음. 확인만(변경 없음)."));
    }
    Ok(registered)
}

// ── reid ────────────────────────────────────────────────────────────────

/// `cmd_reid` — 티켓 하나의 ID 를 다시 매기고 모든 참조를 고쳐 쓴다.
pub(crate) fn cmd_reid(ctx: &Ctx, args: &ReidArgs) -> Result<Exit, PmError> {
    const SURFACE: &str = "board reid NEW-ID prefix";
    let old_id = args.old_id.as_str();
    let requested_new_id = args.new_id.as_str();
    if !is_valid_ticket_id(old_id) {
        return Err(reject(format!(
            "[중단] OLD-ID {} 형식 위반 — `T-NNNN`(무prefix) 또는 `T-<prefix>-NNN`(발행 문법) 이어야 한다.",
            py_repr_str(old_id)
        )));
    }
    if !is_valid_ticket_id(requested_new_id) {
        return Err(reject(format!(
            "[중단] NEW-ID {} 형식 위반 — `T-NNNN`(무prefix) 또는 `T-<prefix>-NNN`(발행 문법·legacy prefix 포함) 이어야 한다.",
            py_repr_str(requested_new_id)
        )));
    }
    let requested_new_prefix = ticket_prefix(requested_new_id);
    let mut new_id = requested_new_id.to_string();
    let mut new_prefix_is_new = false;
    if let Some(requested) = requested_new_prefix.as_deref() {
        let (canonical, is_new) = prefix_target_snapshot(&ctx.home, ctx.out, requested, SURFACE)?;
        new_prefix_is_new = is_new;
        if is_new {
            if let Some(reason) = validate_prefix(&canonical) {
                return Err(reject(format!("[중단] 신규 prefix {} 형식 위반 — {reason}", py_repr_str(&canonical))));
            }
        }
        // 번호 마디의 자릿수는 사용자가 쓴 그대로 둔다.
        let number = requested_new_id.rsplit_once('-').expect("접두 ID 는 `-` 를 품는다").1;
        new_id = format!("T-{canonical}-{number}");
    }
    if old_id == new_id {
        return Err(reject(format!("[중단] OLD 와 NEW 가 같다({old_id}) — 변경 없음.")));
    }
    let build_map = |ctx: &Ctx| -> Result<MapOutcome, PmError> {
        let scanned = prefix_scan(&ctx.home, ctx.out, "reid")?;
        let matches: Vec<&ScannedTicket> = scanned.iter().filter(|t| t.ticket.id == old_id).collect();
        let found = match matches[..] {
            [] => {
                ctx.out.err_line(&format!("[중단] OLD 티켓 {old_id} 을 찾을 수 없다 — 재부여할 대상이 없다."));
                return Ok(MapOutcome::Stop(Exit::UsageError));
            }
            [only] => only,
            _ => {
                let names: Vec<String> = matches
                    .iter()
                    .take(SAMPLE_LIMIT)
                    .map(|t| t.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
                    .collect();
                return Err(reject(format!("[중단] OLD 티켓 {old_id} 가 여러 파일에 존재한다({}) — 먼저 중복을 해소하라.", names.join(", "))));
            }
        };
        let (fm, _) = load_ticket(&found.path).map_err(pm_infra::ticket_store::load_error)?;
        let verdict = ticket_ownership(&ctx.home, ctx.env, ctx.git, ctx.out, &fm, args.task.as_deref(), None)?;
        if !verdict.ok {
            let owner = verdict.owner.clone().unwrap_or_default();
            let fix = owner_session_fix(&owner);
            return Err(reject(format!("[중단] {old_id} 은 `{owner}` 가 claim 중 — reid 는 단일세션 op 다. {fix}. 또는 먼저 unclaim 하라.")));
        }
        let id_map: IdMap = vec![(old_id.to_string(), new_id.clone())];
        let collisions = detect_collisions(&id_map, &ids(&scanned))?;
        if !collisions.is_empty() {
            let sample = collisions.iter().take(SAMPLE_LIMIT).cloned().collect::<Vec<_>>().join(", ");
            return Err(reject(format!(
                "[중단] NEW-ID {new_id} collision — 이미 존재하는 티켓과 번호가 겹친다({sample}). 미사용 ID 로 재부여하라(`pm board prefix list` 로 현황 확인)."
            )));
        }
        Ok(MapOutcome::Map(id_map))
    };
    let mut preview_notice = None;
    let mut approved: Option<String> = None;
    if args.dry_run {
        if new_prefix_is_new {
            preview_notice = requested_new_prefix.as_deref().map(new_prefix_preview_notice);
        }
    } else {
        if let MapOutcome::Stop(exit) = build_map(ctx)? {
            return Ok(exit);
        }
        if let Some(requested) = requested_new_prefix.as_deref() {
            approved = Some(require_prefix_user_ack(&ctx.home, ctx.out, requested, args.user_ack.as_deref(), SURFACE)?);
        }
    }
    let check = |ctx: &Ctx, canonical: &str| -> Result<(), PmError> {
        let requested = requested_new_prefix.as_deref().expect("승인한 새 접두");
        revalidate_prefix_user_ack(&ctx.home, ctx.out, requested, args.user_ack.as_deref(), canonical, SURFACE).map(|_| ())
    };
    let pre_write = approved.as_deref().map(|canonical| move |ctx: &Ctx| check(ctx, canonical));
    let plan = RelabelPlan { op: "reid".into(), label: format!("{old_id} → {new_id}"), dry_run: args.dry_run, preview_notice };
    let mut locked_map = build_map;
    prefix_relabel(ctx, &plan, &mut locked_map, pre_write.as_ref().map(|f| f as &dyn Fn(&Ctx) -> Result<(), PmError>))
}
