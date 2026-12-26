//! 접두 명령 — `reid`, `prefix list`·`rename`·`strip`·`merge`·`delete` (Python `cli/board_prefix.py` 의 명령 몫).
//!
//! 무엇을 바꿀지만 정하고, 미리보기와 쓰기는 `pm_infra::rename` 이 한다. 정하는 함수는 원격이 앞서면 다시 불린다. 새 접두는 같은 값의
//! `--user-ack` 없이는 쓰이지 않는다. `prefix delete` 는 등록부와 task 의 접두 칸만 비운다.

use crate::board::read_home;
use crate::cli::{PrefixCommand, ReidArgs};
use crate::rename_cmd::{run, unchanged};
use pm_core::exit::{Exit, PmError};
use pm_core::prefix_rules::{
    detect_collisions, merge_append_map, merge_reorder_map, parse_prefix_arg, prefix_list_lines, rename_map, sample_with_ellipsis, validate_dst_prefix, IdMap,
    PrefixBucket, PrefixTicket, NO_PREFIX_LABEL,
};
use pm_core::rename_rules::{parse_pairs, PairProblem};
use pm_core::shell_render::shlex_quote;
use pm_core::ticket_rules::{fold_key, ticket_id_number, ticket_prefix, validate_prefix, STATUS_DIRS};
use pm_infra::areas_store::prefix_registered;
use pm_infra::ctx::Ctx;
use pm_infra::paths::tickets_dir;
use pm_infra::pool_store::list_tasks;
use pm_infra::prefix_registry::{prefix_scan, prefix_target_snapshot, require_prefix_user_ack, revalidate_prefix_user_ack, ScannedTicket};
use pm_infra::rename::{already_moved, Change, Decided, Renumber, Request};
use pm_infra::ticket_store::{issued_id_from, load_ticket_soft, sorted_glob};
use std::cell::RefCell;
use std::collections::BTreeSet;

const RENAME_SURFACE: &str = "board prefix rename dst";
const MERGE_SURFACE: &str = "board prefix merge --into";
const REID_SURFACE: &str = "board reid 의 새 접두";

pub(crate) fn cmd_prefix(ctx: &Ctx, command: &PrefixCommand) -> Result<Exit, PmError> {
    match command {
        PrefixCommand::List => cmd_prefix_list(ctx),
        PrefixCommand::Rename { src, dst, user_ack, dry_run, json } => {
            let command = format!("pm board prefix rename {} {}", shlex_quote(src), shlex_quote(dst));
            cmd_prefix_rename(ctx, command, src, dst, &Approval::new(user_ack, *dry_run), *json)
        }
        PrefixCommand::Strip { prefix, dry_run, json } => {
            cmd_prefix_rename(ctx, format!("pm board prefix strip {}", shlex_quote(prefix)), prefix, NO_PREFIX_LABEL, &Approval::new(&None, *dry_run), *json)
        }
        PrefixCommand::Merge { sources, into, user_ack, reorder_chronological, dry_run, json } => {
            cmd_prefix_merge(ctx, sources, into, *reorder_chronological, &Approval::new(user_ack, *dry_run), *json)
        }
        PrefixCommand::Delete { prefix, dry_run, json } => cmd_prefix_delete(ctx, prefix, *dry_run, *json),
    }
}

fn reject(text: String) -> PmError {
    unchanged(PmError::Reject(format!("멈춤: {text}")))
}

/// 새 접두의 승인. 미리보기는 묻지 않고, 새로 생기는 접두를 보인다.
struct Approval<'a> {
    user_ack: Option<&'a str>,
    dry_run: bool,
    /// 앞서 정한 (부른 접두, 정본). 다시 정할 때 달라졌으면 멈춘다.
    seen: RefCell<Vec<(String, String)>>,
}

impl<'a> Approval<'a> {
    fn new(user_ack: &'a Option<String>, dry_run: bool) -> Approval<'a> {
        Approval { user_ack: user_ack.as_deref(), dry_run, seen: RefCell::default() }
    }

    /// 쓸 접두의 정본 표기와, 새로 생기는 접두면 그 이름.
    fn canonical(&self, ctx: &Ctx, requested: Option<&str>, surface: &str) -> Result<(Option<String>, Option<String>), PmError> {
        let Some(requested) = requested else { return Ok((None, None)) };
        let (canonical, is_new) = prefix_target_snapshot(&ctx.home, ctx.out, requested, surface).map_err(unchanged)?;
        if let Some(reason) = is_new.then(|| validate_prefix(requested)).flatten() {
            return Err(reject(format!("신규 {reason}")));
        }
        let mut seen = self.seen.borrow_mut();
        match seen.iter().find(|(name, _)| name == requested) {
            Some((_, before)) if *before != canonical => {
                revalidate_prefix_user_ack(&ctx.home, ctx.out, requested, self.user_ack, before, surface).map_err(unchanged)?;
            }
            Some(_) => {}
            None => seen.push((requested.to_string(), canonical.clone())),
        }
        Ok((Some(canonical.clone()), is_new.then_some(canonical)))
    }

    /// 새 접두를 사용자가 확인했는가. 다른 까닭의 거절을 먼저 본다.
    fn approve(&self, ctx: &Ctx, new: Option<&String>, surface: &str) -> Result<(), PmError> {
        if let Some(new) = new.filter(|_| !self.dry_run) {
            require_prefix_user_ack(&ctx.home, ctx.out, new, self.user_ack, surface).map_err(unchanged)?;
        }
        Ok(())
    }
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
    if !buckets.is_empty() {
        ctx.out.line("접두를 바꾸려면 `pm board prefix rename <지금 접두> <새 접두>`");
    }
    Ok(Exit::Success)
}

// ── prefix rename · strip ───────────────────────────────────────────────

/// `cmd_prefix_rename` — 번호를 둔 채 접두만 바꾼다(`strip` 은 대상 `none`).
fn cmd_prefix_rename(ctx: &Ctx, command: String, raw_src: &str, raw_dst: &str, approval: &Approval, json: bool) -> Result<Exit, PmError> {
    let src = parse_prefix_arg(raw_src);
    let requested = parse_prefix_arg(raw_dst);
    if src == requested {
        return Err(reject(format!("지금 접두와 새 접두가 같다: {raw_src}")));
    }
    if let Some(reason) = validate_dst_prefix(raw_dst, requested.as_deref()) {
        return Err(reject(reason));
    }
    let decide = |ctx: &Ctx| -> Result<Decided, PmError> {
        let scanned = prefix_scan(&ctx.home, ctx.out, "prefix rename").map_err(unchanged)?;
        // 바꿀 티켓이 있을 때만 승인을 묻는다.
        if !scanned.iter().any(|ticket| fold_key(ticket.ticket.prefix.as_deref()) == fold_key(src.as_deref())) {
            let none = format!("접두 {raw_src} 인 티켓이 없다. 바뀐 것 없음");
            return Ok(followed(&scanned, std::slice::from_ref(&src), requested.as_deref(), false).unwrap_or(Decided::Nothing(none)));
        }
        let (dst, new) = approval.canonical(ctx, requested.as_deref(), RENAME_SURFACE)?;
        let mut named = scanned.iter().map(|ticket| ticket.ticket.prefix.as_deref()).filter(|prefix| fold_key(*prefix) == fold_key(src.as_deref()));
        if named.all(|prefix| prefix == dst.as_deref()) {
            return Err(reject(format!("새 접두가 지금 접두와 같다: {}", dst.as_deref().unwrap_or(NO_PREFIX_LABEL))));
        }
        let map = rename_map(src.as_deref(), dst.as_deref(), &tickets(&scanned));
        let collisions = detect_collisions(&map, &ids(&scanned))?;
        if !collisions.is_empty() {
            return Err(reject(format!(
                "{raw_dst} 에 같은 번호가 이미 있다: {}. 번호를 다시 매겨 합친다: `pm board prefix merge {raw_src} --into {raw_dst}`",
                sample_with_ellipsis(&collisions)
            )));
        }
        approval.approve(ctx, new.as_ref(), RENAME_SURFACE)?;
        Ok(go(map, prefixes(&[src.clone()], dst), new))
    };
    run(ctx, &Request { command, decide: &decide }, approval.dry_run, json)
}

/// 접두 칸이 바뀌는 것. 무접두에는 칸이 없다.
fn prefixes(sources: &[Option<String>], into: Option<String>) -> Vec<(String, Option<String>)> {
    sources.iter().flatten().map(|source| (source.clone(), into.clone())).collect()
}

/// 원본에 티켓이 없으면, 다른 PC 가 이미 바꾼 것인지 지난 번호에서 본다. 그러면 이 PC 의 기록만 그 짝으로 맞춘다. 순서대로 다시 매긴
/// 합치기(`reorder`)는 대상의 번호도 바꾼다.
fn followed(scanned: &[ScannedTicket], sources: &[Option<String>], into: Option<&str>, reorder: bool) -> Option<Decided> {
    let from = |id: &str| sources.iter().any(|source| fold_key(source.as_deref()) == fold_key(ticket_prefix(id).as_deref()));
    let renumbered = |id: &str| reorder && fold_key(ticket_prefix(id).as_deref()) == fold_key(into);
    let targets: Vec<&ScannedTicket> = scanned.iter().filter(|ticket| fold_key(ticket.ticket.prefix.as_deref()) == fold_key(into)).collect();
    let into = targets.iter().find(|ticket| ticket.formerly.iter().any(|id| from(id)))?.ticket.prefix.clone();
    let pairs = targets.iter().flat_map(|ticket| ticket.formerly.iter().filter(|id| from(id) || renumbered(id)).map(|id| (id.clone(), ticket.ticket.id.clone())));
    Some(go(pairs.collect(), prefixes(sources, into), None))
}

fn go(ids: IdMap, prefixes: Vec<(String, Option<String>)>, approval: Option<String>) -> Decided {
    Decided::Go(Change::Tickets(Renumber { ids, prefixes, approval }))
}

// ── prefix merge ────────────────────────────────────────────────────────

/// `cmd_prefix_merge` — 원본 접두들을 created 순으로 대상에 다시 매긴다(기본은 대상 최대 번호 뒤, 선택으로 전체 다시 매기기).
fn cmd_prefix_merge(ctx: &Ctx, raw_sources: &[String], raw_into: &str, reorder: bool, approval: &Approval, json: bool) -> Result<Exit, PmError> {
    let sources: Vec<Option<String>> = raw_sources.iter().map(|source| parse_prefix_arg(source)).collect();
    let requested = parse_prefix_arg(raw_into);
    if let Some(reason) = validate_dst_prefix(raw_into, requested.as_deref()) {
        return Err(reject(reason));
    }
    if sources.iter().any(|source| fold_key(source.as_deref()) == fold_key(requested.as_deref())) {
        return Err(reject(format!("--into 의 {raw_into} 가 합칠 접두에도 있다")));
    }
    let decide = |ctx: &Ctx| -> Result<Decided, PmError> {
        let scanned = prefix_scan(&ctx.home, ctx.out, "prefix merge").map_err(unchanged)?;
        let mut set = tickets(&scanned);
        if !set.iter().any(|ticket| sources.iter().any(|source| fold_key(source.as_deref()) == fold_key(ticket.prefix.as_deref()))) {
            let none = "합칠 티켓이 없다. 바뀐 것 없음".to_string();
            return Ok(followed(&scanned, &sources, requested.as_deref(), reorder).unwrap_or(Decided::Nothing(none)));
        }
        let (into, new) = approval.canonical(ctx, requested.as_deref(), MERGE_SURFACE)?;
        let map = if reorder {
            merge_reorder_map(&sources, into.as_deref(), &set)
        } else {
            // 지난 번호는 다시 쓰지 않는다. 가장 큰 지난 번호 뒤에서부터 매긴다.
            for former in scanned.iter().flat_map(|ticket| &ticket.formerly).filter(|id| fold_key(ticket_prefix(id).as_deref()) == fold_key(into.as_deref())) {
                let num = ticket_id_number(former)?.unwrap_or(0);
                set.push(PrefixTicket { id: former.clone(), num, prefix: into.clone(), created: String::new() });
            }
            merge_append_map(&sources, into.as_deref(), &set)
        };
        approval.approve(ctx, new.as_ref(), MERGE_SURFACE)?;
        Ok(go(map, prefixes(&sources, into), new))
    };
    let mut command = format!("pm board prefix merge {} --into {}", raw_sources.iter().map(|source| shlex_quote(source)).collect::<Vec<_>>().join(" "), shlex_quote(raw_into));
    if reorder {
        command.push_str(" --reorder-chronological");
    }
    run(ctx, &Request { command, decide: &decide }, approval.dry_run, json)
}

// ── prefix delete ───────────────────────────────────────────────────────

/// `cmd_prefix_delete` — 티켓이 없는(대소문자 접어 셈) 접두의 등록부 칸과 task 의 접두를 비운다.
fn cmd_prefix_delete(ctx: &Ctx, raw: &str, dry_run: bool, json: bool) -> Result<Exit, PmError> {
    let Some(target) = parse_prefix_arg(raw) else { return Err(reject("none 은 접두가 없는 번호라 지울 것이 없다".into())) };
    let decide = |ctx: &Ctx| -> Result<Decided, PmError> {
        let key = fold_key(Some(&target));
        let scanned = prefix_scan(&ctx.home, ctx.out, "prefix delete").map_err(unchanged)?;
        let count = scanned.iter().filter(|ticket| fold_key(ticket.ticket.prefix.as_deref()) == key).count();
        if count > 0 {
            return Err(reject(format!(
                "접두 {raw} 에 티켓이 {count}개 있다. 티켓이 없는 접두만 지운다. 바꾸려면 `pm board prefix rename {raw} <새 접두>`, 합치려면 `pm board prefix merge {raw} --into <접두>`"
            )));
        }
        let used = list_tasks(&ctx.home)?.iter().any(|task| fold_key(task.prefix.as_deref()) == key);
        if !used && !prefix_registered(&ctx.home, &target)? {
            return Ok(Decided::Nothing(format!("접두 {raw} 는 티켓도 등록도 없다. 바뀐 것 없음")));
        }
        Ok(go(IdMap::new(), prefixes(&[Some(target.clone())], None), None))
    };
    run(ctx, &Request { command: format!("pm board prefix delete {}", shlex_quote(raw)), decide: &decide }, dry_run, json)
}

// ── reid ────────────────────────────────────────────────────────────────

/// `cmd_reid` — 적은 짝대로 번호를 바꾼다.
pub(crate) fn cmd_reid(ctx: &Ctx, args: &ReidArgs) -> Result<Exit, PmError> {
    let approval = Approval::new(&args.user_ack, args.dry_run);
    let command = |pairs: &[String]| format!("pm board reid {}", pairs.iter().map(|pair| shlex_quote(pair)).collect::<Vec<_>>().join(" "));
    let decide = |ctx: &Ctx| -> Result<Decided, PmError> {
        let scanned = prefix_scan(&ctx.home, ctx.out, "reid").map_err(unchanged)?;
        let former: Vec<String> = scanned.iter().flat_map(|ticket| ticket.formerly.clone()).collect();
        // 모두 적은 대로 바뀌어 있으면 이 PC 의 기록만 맞춘다. 밀어 옮긴 범위의 옛 번호에는 지난 번호도 든다.
        let every: Vec<String> = ids(&scanned).into_iter().chain(former.clone()).collect::<BTreeSet<_>>().into_iter().collect();
        if let Ok(pairs) = parse_pairs(&args.pairs, &every, &[]) {
            if already_moved(ctx, &scanned, &pairs)? {
                return Ok(go(pairs, Vec::new(), None));
            }
        }
        let mut pairs = match parse_pairs(&args.pairs, &ids(&scanned), &former) {
            Ok(pairs) => pairs,
            Err(problem) => {
                let text = match problem {
                    PairProblem::Form(text) => text,
                    PairProblem::Missing(id) => format!("{id} 를 찾지 못했다"),
                };
                ctx.out.err_line(&format!("멈춤: {text}\n바뀐 것 없음"));
                return Ok(Decided::Stop(Exit::UsageError));
            }
        };
        // 일부가 이미 다른 번호로 바뀌었다.
        let live = |id: &str| scanned.iter().any(|ticket| ticket.ticket.id == id);
        let now = |id: &str| scanned.iter().find(|ticket| ticket.formerly.iter().any(|name| name == id)).map(|ticket| ticket.ticket.id.as_str());
        let moved: Vec<(&str, &str)> = pairs.iter().filter(|(old, _)| !live(old)).filter_map(|(old, _)| Some((old.as_str(), now(old)?))).collect();
        if !moved.is_empty() {
            let told: Vec<String> = moved.iter().map(|(old, now)| format!("{old} 는 {now} 로 바뀌었다")).collect();
            let left: Vec<String> = pairs
                .iter()
                .map(|(old, new)| (if live(old) { old } else { now(old).unwrap_or(old) }, new))
                .filter(|(old, new)| old != new)
                .map(|(old, new)| format!("{old}={new}"))
                .collect();
            let follow: Vec<String> = moved.iter().map(|(old, now)| format!("{old}={now}")).collect();
            let again = if left.is_empty() { String::new() } else { format!(". 다시 부른다: `{}`", command(&left)) };
            // 두 옛 번호가 지금 한 티켓의 것이면 한 명령으로 맞출 수 없다.
            let apart = moved.iter().map(|(_, now)| now).collect::<BTreeSet<_>>().len() == moved.len();
            let here = if apart { format!("\n이 PC 의 기록만 맞추려면: `{}`", command(&follow)) } else { String::new() };
            return Err(reject(format!("{}{again}{here}", told.join(", "))));
        }
        let mut new_prefixes: Vec<String> = Vec::new();
        for (_, new) in &mut pairs {
            let Some(requested) = ticket_prefix(new) else { continue };
            let (canonical, added) = approval.canonical(ctx, Some(&requested), REID_SURFACE)?;
            let canonical = canonical.unwrap_or(requested);
            // 번호 마디의 자릿수는 사용자가 쓴 그대로 둔다.
            *new = format!("T-{canonical}-{}", new.rsplit_once('-').map_or("", |(_, digits)| digits));
            new_prefixes.extend(added.filter(|added| !new_prefixes.contains(added)));
        }
        if new_prefixes.len() > 1 {
            return Err(reject(format!("새 접두가 둘 이상 생긴다: {}. 접두마다 나눠 부른다", new_prefixes.join(", "))));
        }
        if let Some((old, _)) = pairs.iter().find(|(old, new)| old == new) {
            return Err(reject(format!("{old} 의 새 번호가 지금 번호와 같다")));
        }
        approval.approve(ctx, new_prefixes.first(), REID_SURFACE)?;
        Ok(go(pairs, Vec::new(), new_prefixes.pop()))
    };
    run(ctx, &Request { command: command(&args.pairs), decide: &decide }, args.dry_run, args.json)
}
