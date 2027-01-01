//! 프리픽스 명령 `prefix list`, `set`, `rename` 과 번호를 직접 고르는 `reid`.
//!
//! 무엇을 바꿀지만 정하고, 미리보기와 쓰기는 `pm_infra::rename` 이 한다. 정하는 함수는 원격이 앞서면 다시 불린다. 새 프리픽스는 같은 값의
//! `--user-ack` 없이는 쓰이지 않는다(`Approval`).

use crate::board::read_home;
use crate::cli::{PrefixCommand, ReidArgs};
use crate::rename_cmd::{run, unchanged};
use pm_core::exit::{Exit, PmError};
use pm_core::prefix_rules::{numbers_in, parse_prefix_arg, prefix_list_lines, relabeled, IdMap, PrefixBucket, PrefixTicket};
use pm_core::rename_rules::{parse_pairs, PairProblem};
use pm_core::shell_render::shlex_quote;
use pm_core::ticket_rules::{fold_key, is_valid_ticket_id, ticket_id_number, ticket_prefix, validate_prefix, STATUS_DIRS};
use pm_infra::areas_store::registered_prefixes;
use pm_infra::ctx::Ctx;
use pm_infra::out::Out;
use pm_infra::paths::{rel_to_repo, tickets_dir};
use pm_infra::pool_store::list_tasks;
use pm_infra::prefix_registry::{prefix_scan, prefix_target_snapshot, require_prefix_user_ack, revalidate_prefix_user_ack, ScannedTicket};
use pm_infra::rename::{already_moved, held_by_others, Change, Decided, Renumber, Request};
use pm_infra::ticket_store::{issued_id_from, load_ticket_soft, next_number, sorted_glob};
use std::cell::RefCell;
use std::collections::BTreeSet;

const RENAME_SURFACE: &str = "board prefix rename";
const SET_SURFACE: &str = "board prefix set";
const REID_SURFACE: &str = "board reid";

pub(crate) fn cmd_prefix(ctx: &Ctx, command: &PrefixCommand) -> Result<Exit, PmError> {
    match command {
        PrefixCommand::List => cmd_prefix_list(ctx),
        PrefixCommand::Set { prefix, ids, user_ack, dry_run, json } => cmd_prefix_set(ctx, prefix, ids, &Approval::new(user_ack, *dry_run, *json)),
        PrefixCommand::Rename { src, dst, user_ack, dry_run, json } => cmd_prefix_rename(ctx, src, dst, &Approval::new(user_ack, *dry_run, *json)),
    }
}

fn reject(text: String) -> PmError {
    unchanged(PmError::Reject(format!("멈춤: {text}")))
}

/// 인자를 잘못 적은 것.
fn misused(ctx: &Ctx, text: &str) -> Exit {
    ctx.out.err_line(&format!("멈춤: {text}\n바뀐 것 없음"));
    Exit::UsageError
}

/// 처음 쓰는 프리픽스의 승인. 미리보기는 묻지 않고, 새로 생기는 프리픽스를 보인다.
struct Approval<'a> {
    user_ack: Option<&'a str>,
    dry_run: bool,
    json: bool,
    /// 앞서 정한 (부른 프리픽스, 정본). 다시 정할 때 달라졌으면 멈춘다.
    seen: RefCell<Vec<(String, String)>>,
}

impl<'a> Approval<'a> {
    fn new(user_ack: &'a Option<String>, dry_run: bool, json: bool) -> Approval<'a> {
        Approval { user_ack: user_ack.as_deref(), dry_run, json, seen: RefCell::default() }
    }

    /// 쓸 프리픽스의 정본 표기와, 새로 생기는 프리픽스면 그 이름.
    fn canonical(&self, ctx: &Ctx, requested: Option<&str>, surface: &str) -> Result<(Option<String>, Option<String>), PmError> {
        let Some(requested) = requested else { return Ok((None, None)) };
        let (canonical, is_new) = prefix_target_snapshot(&ctx.home, ctx.out, requested, surface).map_err(unchanged)?;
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

    /// 새 프리픽스를 사용자가 확인했는가. 다른 까닭의 거절을 먼저 본다. `command` 는 부른 명령이다.
    fn approve(&self, ctx: &Ctx, new: Option<&String>, surface: &str, command: &str) -> Result<(), PmError> {
        let Some(new) = new.filter(|_| !self.dry_run) else { return Ok(()) };
        // JSON 을 낼 때는 표준 출력에 결과만 낸다.
        let quiet = self.json.then(|| Out::capture().0);
        match require_prefix_user_ack(&ctx.home, quiet.as_ref().unwrap_or(ctx.out), new, self.user_ack, surface) {
            Ok(_) => Ok(()),
            Err(PmError::Reject(text)) => Err(unchanged(PmError::Reject(format!("{text}\n  사용자가 확인했으면: `{command} --user-ack {}`", shlex_quote(new))))),
            Err(error) => Err(error),
        }
    }
}

fn ids(scanned: &[ScannedTicket]) -> Vec<String> {
    scanned.iter().map(|t| t.ticket.id.clone()).collect()
}

fn same(one: Option<&str>, other: Option<&str>) -> bool {
    fold_key(one) == fold_key(other)
}

fn go(change: Renumber) -> Decided {
    Decided::Go(Change::Tickets(change))
}

// ── prefix list ─────────────────────────────────────────────────────────

/// `cmd_prefix_list` — 읽기 명령. 상태 폴더의 발행 ID 를 프리픽스마다 모은다.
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
        ctx.out.line("티켓에 붙이거나 떼기: `pm board prefix set <프리픽스|none> <티켓…>`");
        ctx.out.line("통째로 바꾸기: `pm board prefix rename <지금 프리픽스> <새 프리픽스|none>`");
    }
    Ok(Exit::Success)
}

// ── prefix set ──────────────────────────────────────────────────────────

fn set_command(raw: &str, ids: &[&str]) -> String {
    format!("pm board prefix set {} {}", shlex_quote(raw), ids.iter().map(|id| shlex_quote(id)).collect::<Vec<_>>().join(" "))
}

/// 고른 티켓에 프리픽스를 붙이거나(`none` 이면) 뗀다. 번호는 `numbers_in` 이 준다. 못 바꾸는 티켓이 하나라도 있으면 아무것도 바꾸지 않는다.
fn cmd_prefix_set(ctx: &Ctx, raw: &str, given: &[String], approval: &Approval) -> Result<Exit, PmError> {
    if is_valid_ticket_id(raw) {
        let (tickets, words): (Vec<&str>, Vec<&str>) = std::iter::once(raw).chain(given.iter().map(String::as_str)).partition(|word| is_valid_ticket_id(word));
        return Ok(misused(ctx, &format!("프리픽스를 먼저 적는다: `{}`", set_command(words.first().unwrap_or(&"pay"), &tickets))));
    }
    let requested = parse_prefix_arg(raw);
    let shown = requested.as_ref().map_or("프리픽스가 없다".to_string(), |prefix| format!("{prefix} 다"));
    let command = set_command(raw, &given.iter().map(String::as_str).collect::<Vec<_>>());
    let decide = |ctx: &Ctx| -> Result<Decided, PmError> {
        let scanned = prefix_scan(&ctx.home, ctx.out, "prefix set").map_err(unchanged)?;
        let (mut picked, mut moved, mut blocked, mut notes) = (Vec::<&ScannedTicket>::new(), IdMap::new(), Vec::new(), Vec::new());
        let mut pick = |ticket| if !picked.contains(&ticket) { picked.push(ticket) };
        let mut seen = BTreeSet::new();
        for id in given.iter().filter(|id| seen.insert(id.as_str())) {
            let found: Vec<&ScannedTicket> = scanned.iter().filter(|ticket| ticket.ticket.id == *id).collect();
            let now = || scanned.iter().find(|ticket| ticket.ticket.formerly.contains(id));
            match found.as_slice() {
                [ticket] if same(ticket.ticket.prefix.as_deref(), requested.as_deref()) => notes.push(format!("{id} 는 이미 {shown}")),
                [ticket] => pick(*ticket),
                [] => match now() {
                    Some(ticket) if same(ticket.ticket.prefix.as_deref(), requested.as_deref()) => moved.push((id.clone(), ticket.ticket.id.clone())),
                    Some(ticket) => {
                        blocked.push((id.clone(), format!("지금 번호는 {} 다", ticket.ticket.id)));
                        pick(ticket);
                    }
                    None => blocked.push((id.clone(), "그런 티켓이 없다. 번호 보기: `pm board list`".to_string())),
                },
                several => {
                    let files: Vec<String> = several.iter().map(|ticket| rel_to_repo(&ctx.home, &ticket.path)).collect();
                    blocked.push((id.clone(), format!("파일이 둘 이상이다: {}. 하나만 남긴 뒤 다시 부른다", files.join(", "))));
                }
            }
        }
        let held = held_by_others(ctx, &picked)?;
        picked.retain(|ticket| !held.iter().any(|(id, _)| *id == ticket.ticket.id));
        blocked.extend(held);
        if picked.is_empty() && blocked.is_empty() {
            if moved.is_empty() {
                return Ok(Decided::Nothing(notes.into_iter().chain(["바꿀 것이 없다".to_string()]).collect::<Vec<_>>().join("\n")));
            }
            // 모두 이미 바뀌었다. 이 PC 의 기록만 맞춘다.
            return Ok(go(Renumber { ids: moved, notes, ..Renumber::default() }));
        }
        blocked.extend(moved.into_iter().map(|(old, now)| (old.clone(), format!("이미 {now} 로 바뀌었다. 이 PC 의 기록을 맞추려면: `{}`", set_command(raw, &[&old])))));
        let (into, new) = approval.canonical(ctx, requested.as_deref(), SET_SURFACE)?;
        if let Some(reason) = new.as_deref().and_then(validate_prefix) {
            return Ok(Decided::Stop(misused(ctx, &reason)));
        }
        let every: Vec<PrefixTicket> = scanned.iter().map(|ticket| ticket.ticket.clone()).collect();
        let next = next_number(&ctx.home, ctx.out, into.as_deref())?;
        let ids = numbers_in(&picked.iter().map(|ticket| &ticket.ticket).collect::<Vec<_>>(), &every, &next);
        if blocked.is_empty() {
            approval.approve(ctx, new.as_ref(), SET_SURFACE, &command)?;
        }
        let rest = (!blocked.is_empty() && !picked.is_empty()).then(|| set_command(raw, &picked.iter().map(|ticket| ticket.ticket.id.as_str()).collect::<Vec<_>>()));
        Ok(go(Renumber { approval: new.filter(|_| !ids.is_empty()), ids, blocked, rest, notes, ..Renumber::default() }))
    };
    run(ctx, &Request { command: command.clone(), decide: &decide }, approval.dry_run, approval.json)
}

// ── prefix rename ───────────────────────────────────────────────────────

/// 프리픽스 하나를 통째로 바꾸거나 합치거나(`none` 이면) 뗀다. 등록부의 칸과 이 PC 의 task 의 프리픽스도 함께 바뀐다.
fn cmd_prefix_rename(ctx: &Ctx, raw_src: &str, raw_dst: &str, approval: &Approval) -> Result<Exit, PmError> {
    let src = parse_prefix_arg(raw_src);
    let requested = parse_prefix_arg(raw_dst);
    if src == requested {
        return Ok(misused(ctx, &format!("지금 프리픽스와 새 프리픽스가 같다: {raw_src}")));
    }
    let recased = same(src.as_deref(), requested.as_deref());
    let command = format!("pm board prefix rename {} {}", shlex_quote(raw_src), shlex_quote(raw_dst));
    let decide = |ctx: &Ctx| -> Result<Decided, PmError> {
        let scanned = prefix_scan(&ctx.home, ctx.out, "prefix rename").map_err(unchanged)?;
        let mut picked: Vec<&ScannedTicket> = scanned.iter().filter(|ticket| same(ticket.ticket.prefix.as_deref(), src.as_deref())).collect();
        let of_src = |prefix: Option<&str>| prefix.is_some() && same(prefix, src.as_deref());
        // 표기까지 이미 새것인 칸은 바꿀 것이 아니다.
        let stale = |prefix: Option<&str>| of_src(prefix) && prefix != requested.as_deref();
        let registered = registered_prefixes(&ctx.home)?.iter().any(|prefix| stale(Some(prefix)));
        let prefixes = |into: Option<String>| src.iter().map(|src| (src.clone(), into.clone())).collect::<Vec<_>>();
        if picked.is_empty() && !registered {
            if let Some((ids, into)) = followed(&scanned, src.as_deref(), requested.as_deref()) {
                return Ok(go(Renumber { ids, prefixes: prefixes(into), ..Renumber::default() }));
            }
        }
        let cells = registered || list_tasks(&ctx.home)?.iter().any(|task| stale(task.prefix.as_deref()));
        if !cells && picked.iter().all(|ticket| recased && ticket.ticket.prefix == requested) {
            let who = if src.is_some() { format!("프리픽스 {raw_src} 를") } else { "프리픽스 없는 번호를".to_string() };
            return Ok(Decided::Nothing(if picked.is_empty() { format!("{who} 쓰는 티켓이 없다\n바꿀 것이 없다") } else { format!("이미 {raw_dst} 다\n바꿀 것이 없다") }));
        }
        // 대소문자만 바꾸는 것은 새 프리픽스가 아니다.
        let (into, new) = if recased { (requested.clone(), None) } else { approval.canonical(ctx, requested.as_deref(), RENAME_SURFACE)? };
        if let Some(reason) = new.as_deref().or(into.as_deref().filter(|_| recased)).and_then(validate_prefix) {
            return Ok(Decided::Stop(misused(ctx, &reason)));
        }
        let blocked = held_by_others(ctx, &picked)?;
        picked.retain(|ticket| !blocked.iter().any(|(id, _)| *id == ticket.ticket.id));
        let tickets: Vec<&PrefixTicket> = picked.iter().map(|ticket| &ticket.ticket).collect();
        let every: Vec<PrefixTicket> = scanned.iter().map(|ticket| ticket.ticket.clone()).collect();
        let next = next_number(&ctx.home, ctx.out, into.as_deref())?;
        if !blocked.is_empty() {
            // 나머지만 옮기는 것은 `prefix set` 의 일이다.
            let ids = numbers_in(&tickets, &every, &next);
            let rest = (!ids.is_empty()).then(|| set_command(raw_dst, &tickets.iter().map(|ticket| ticket.id.as_str()).collect::<Vec<_>>()));
            return Ok(go(Renumber { approval: new.filter(|_| !ids.is_empty()), ids, blocked, rest, ..Renumber::default() }));
        }
        let ids = if recased || !next.used { relabeled(&tickets, into.as_deref(), next.number) } else { numbers_in(&tickets, &every, &next) };
        approval.approve(ctx, new.as_ref(), RENAME_SURFACE, &command)?;
        Ok(go(Renumber { ids, prefixes: prefixes(into), approval: new, ..Renumber::default() }))
    };
    run(ctx, &Request { command: command.clone(), decide: &decide }, approval.dry_run, approval.json)
}

/// 쓰는 티켓이 없으면, 다른 PC 가 이미 바꾼 것인지 지난 번호에서 본다. 그러면 이 PC 의 기록만 그 짝으로 맞춘다. 짝과 지금 표기를 준다.
fn followed(scanned: &[ScannedTicket], src: Option<&str>, into: Option<&str>) -> Option<(IdMap, Option<String>)> {
    let from = |id: &&String| same(src, ticket_prefix(id).as_deref());
    let targets = || scanned.iter().map(|ticket| &ticket.ticket).filter(|ticket| same(ticket.prefix.as_deref(), into));
    let written = targets().find(|ticket| ticket.formerly.iter().any(|id| from(&id)))?.prefix.clone();
    let pairs = targets().flat_map(|ticket| ticket.formerly.iter().filter(from).map(|id| (id.clone(), ticket.id.clone())));
    Some((pairs.collect(), written))
}

// ── reid ────────────────────────────────────────────────────────────────

/// `cmd_reid` — 적은 짝대로 번호를 바꾼다.
pub(crate) fn cmd_reid(ctx: &Ctx, args: &ReidArgs) -> Result<Exit, PmError> {
    let approval = Approval::new(&args.user_ack, args.dry_run, args.json);
    let command = |pairs: &[String]| format!("pm board reid {}", pairs.iter().map(|pair| shlex_quote(pair)).collect::<Vec<_>>().join(" "));
    let decide = |ctx: &Ctx| -> Result<Decided, PmError> {
        let scanned = prefix_scan(&ctx.home, ctx.out, "reid").map_err(unchanged)?;
        let former: Vec<String> = scanned.iter().flat_map(|ticket| ticket.ticket.formerly.clone()).collect();
        // 모두 적은 대로 바뀌어 있으면 이 PC 의 기록만 맞춘다. 밀어 옮긴 범위의 옛 번호에는 지난 번호도 든다.
        let every: Vec<String> = ids(&scanned).into_iter().chain(former.clone()).collect::<BTreeSet<_>>().into_iter().collect();
        if let Ok(pairs) = parse_pairs(&args.pairs, &every, &[]) {
            if already_moved(ctx, &scanned, &pairs)? {
                return Ok(go(Renumber { ids: pairs, ..Renumber::default() }));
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
        let now = |id: &str| scanned.iter().find(|ticket| ticket.ticket.formerly.iter().any(|name| name == id)).map(|ticket| ticket.ticket.id.as_str());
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
            if let Some(reason) = added.as_deref().and_then(validate_prefix) {
                return Err(reject(format!("신규 {reason}")));
            }
            new_prefixes.extend(added.filter(|added| !new_prefixes.contains(added)));
        }
        if new_prefixes.len() > 1 {
            return Err(reject(format!("새 프리픽스가 둘 이상 생긴다: {}. 프리픽스마다 나눠 부른다", new_prefixes.join(", "))));
        }
        if let Some((old, _)) = pairs.iter().find(|(old, new)| old == new) {
            return Err(reject(format!("{old} 의 새 번호가 지금 번호와 같다")));
        }
        approval.approve(ctx, new_prefixes.first(), REID_SURFACE, &command(&args.pairs))?;
        Ok(go(Renumber { ids: pairs, approval: new_prefixes.pop(), ..Renumber::default() }))
    };
    run(ctx, &Request { command: command(&args.pairs), decide: &decide }, args.dry_run, args.json)
}
