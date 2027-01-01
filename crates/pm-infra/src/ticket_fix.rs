//! 이미 만든 티켓을 고치고, 버리고, 다시 여는 계획. 미리보기와 실행이 같은 함수를 부른다.
//!
//! 계획은 못 하는 티켓의 까닭을 `Fix::blocked` 에 모두 모으고, 나머지를 바꾸면 어떻게 되는지를 `Edits` 에 짠다. 못 하는 것이 하나라도 있으면 부르는
//! 쪽이 올리지 않는다.

use crate::clock::now_utc;
use crate::cluster_store::BRANCH_KEY;
use crate::ctx::Ctx;
use crate::fs::{exists, listed_names};
use crate::lease_store::{identity_tag, user_name};
use crate::out::Out;
use crate::paths::{rel_to_repo, tickets_dir};
use crate::pool_store::Records;
use crate::record_push::{Edits, Place};
use crate::rename::{being_edited, document_text, files_under, has_markdown_name, home_documents, records_now, refuse_occupied, shipped};
use crate::round_maintenance::discard_round_pending_notice;
use crate::session_store::caller;
use crate::ticket_links::{counted, field, list_field, mentions, owner, ticket_paths, waiting_for, Mention};
use crate::ticket_store::{
    cluster_of_record, cluster_record_path, cluster_tickets, clusters_dir, find_ticket_exact, find_ticket_for_mutation, load_cluster, load_ticket_mapping, load_ticket_soft,
    move_ticket_edit, pop_key, read_ticket, set_key, ticket_document, ticket_now, write_cluster, write_ticket, FindTicketError,
};
use pm_core::cluster_rules::{cluster_id_for_name, is_auto_cluster_id, new_cluster_fm, CLUSTER_ID_PREFIX, CLUSTER_STATUS_OPEN};
use pm_core::exit::{EngineError, PmError};
use pm_core::finish_rules::NO_FILES;
use pm_core::fix_rules::{change_line, field_changes, retitled, FieldChange, ListEdit};
use pm_core::rename_rules::{Places, Words};
use pm_core::session_rules::project_wide_name;
use pm_core::shell_render::shlex_quote;
use pm_core::ticket_lint::find_cycles;
use pm_core::ticket_rules::{is_valid_ticket_id, slugify, ticket_id_from_filename, DISPOSITION_DROPPED, DISPOSITION_MERGED, STATUS_DIRS, TERMINAL_STATUS_DIRS};
use pm_core::worktree_records::SessionRow;
use pm_pycompat::pyyaml::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

const DRAFT: &str = "draft";
const OPEN: &str = "open";
const DISCARDED: &str = "discarded";
/// 티켓의 결과 줄에 보이지 않는 칸. 상태와 까닭의 줄이 함께 말한다.
const QUIET_KEYS: [&str; 7] = ["updated", "disposition", "discarded_from", "claimed_by", "claimed_at", "claimed_rev", "completed_at"];

pub(crate) fn stopped(text: impl std::fmt::Display) -> PmError {
    PmError::Reject(format!("멈춤: {text}\n바뀐 것 없음"))
}

fn text(value: &str) -> Value {
    Value::Str(value.to_string())
}

fn texts(values: &[String]) -> Value {
    Value::Seq(values.iter().map(|value| text(value)).collect())
}

/// 고침 하나가 바꿀 것. 미리보기와 실행이 함께 쓴다.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fix {
    /// (번호, 바뀐 것 한 줄). 결정 기록과 log 도 이 꼴을 쓴다.
    pub changes: Vec<(String, String)>,
    /// 함께 바뀌는 것(파일 이름, 묶음, 기다리던 티켓)과 그대로 두는 곳.
    pub also: Vec<String>,
    /// 알릴 것(일하는 세션, 쓰던 글이 함께 올라가는 파일).
    pub notes: Vec<String>,
    /// (번호, 까닭과 대신 할 명령).
    pub blocked: Vec<(String, String)>,
    /// (번호, 옛 파일 이름, 새 파일 이름). 확장자를 뺀 것.
    pub stems: Vec<(String, String, String)>,
    /// 커밋 제목에서 명령의 이름 뒤에 적을 글. 비었으면 `changes` 로 만든다.
    pub subject: String,
}

// ── 고칠 수 있는가 ──────────────────────────────────────────────────────────

/// 티켓에 하려는 일.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// 제목, 선행, 고칠 파일처럼 자리를 바꾸지 않는 칸.
    Fields,
    /// 다른 task 나 묶음으로 옮기기.
    Move,
    Discard,
}

/// 이 티켓이나 그 묶음 전체를 맡은 세션들의 (이름, task). 전체 시험을 기다리는 리뷰도 든다.
fn workers(records: &Records, id: &str, cluster: &str) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = Vec::new();
    let mut add = |name: &str, task: &str| {
        let worker = (name.to_string(), task.to_string());
        if !found.contains(&worker) {
            found.push(worker);
        }
    };
    // 묶음을 맡긴 일은 그때의 멤버마다 한 줄이고 모두 묶음의 이름이 있다. 티켓만 맡긴 일에는 없다.
    let on = |ticket: Option<&str>, whole: Option<&str>| ticket == Some(id) || (!cluster.is_empty() && whole == Some(cluster));
    for row in &records.sessions {
        if row.work.iter().any(|work| on(work.ticket.as_deref(), work.cluster.as_deref())) {
            add(&row.name, &row.task);
        }
    }
    for lease in &records.leases {
        for waiting in lease.waiting.iter().filter(|waiting| on(None, Some(&waiting.cluster))) {
            add(&waiting.name, if project_wide_name(&waiting.name) { "" } else { &lease.session });
        }
    }
    found
}

fn names(workers: &[(String, String)]) -> String {
    workers.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>().join(", ")
}

/// 그 세션들을 거두는 명령. 부르는 세션과 task 가 다르면 task 를 적는다.
fn end_commands(caller: Option<&SessionRow>, workers: &[(String, String)]) -> String {
    let one = |(name, task): &(String, String)| {
        let given = if task.is_empty() || caller.is_some_and(|row| row.task == *task) { String::new() } else { format!(" --task {}", shlex_quote(task)) };
        format!("`pm session end {name} --force{given}`")
    };
    workers.iter().map(one).collect::<Vec<_>>().join(", ")
}

/// 고치거나 옮기거나 버리지 못하는 까닭과 대신 할 명령. 없으면 None.
pub fn may_fix(ctx: &Ctx, records: &Records, caller: Option<&SessionRow>, id: &str, status: &str, fm: &Value, act: Act) -> Result<Option<String>, PmError> {
    if TERMINAL_STATUS_DIRS.contains(&status) {
        return Ok(match act {
            Act::Fields => None,
            Act::Move => Some("끝난 티켓은 옮기지 않는다".to_string()),
            Act::Discard => Some(format!("이미 끝난 티켓이다 ({status}). 먼저 연다: `pm board reopen {id} --reason '<까닭>'`")),
        });
    }
    // 잡은 상태의 것만 잡은 이가 있다. 열린 티켓에 남은 이름은 지난 것이다.
    let holder = if matches!(status, DRAFT | OPEN) { String::new() } else { field(fm, "claimed_by") };
    let (user, task) = holder.rsplit_once('/').map_or((None, holder.as_str()), |(user, task)| (Some(user), task));
    let task = records.task_now(task);
    if !holder.is_empty() {
        let mine = match user {
            Some(user) => user_name(&ctx.home, ctx.git, None)?.as_deref() == Some(user),
            None => true,
        };
        if !mine || !records.tasks.iter().any(|row| row.name == task) {
            return Ok(Some(format!("{holder} 이 잡았다. 그쪽이 놓거나 끝낸 뒤에 고친다")));
        }
        if caller.is_some_and(|row| row.task != task) {
            return Ok(Some(format!("task {task} 이 잡았다. 그 PM 에게 말한다: `pm session send pm@{task} '<글>'`")));
        }
    }
    if act == Act::Fields {
        return Ok(None);
    }
    let working = workers(records, id, &field(fm, "cluster"));
    let held = act == Act::Move && !holder.is_empty();
    let release = format!("`pm board unclaim {id} --task {}`", shlex_quote(task));
    Ok(match (working.is_empty(), held) {
        (true, false) => None,
        (true, true) => Some(format!("잡은 티켓이다. 먼저 놓는다: {release}")),
        (false, true) => Some(format!("잡은 티켓이고 {} 가 일하는 중이다. 먼저 거두고 놓는다: {}, {release}", names(&working), end_commands(caller, &working))),
        (false, false) => Some(format!("{} 가 일하는 중이다. 먼저 거둔다: {}", names(&working), end_commands(caller, &working))),
    })
}

/// 선행으로 적을 수 없는 까닭(없음, 지난 번호, 버림, 자기 자신). `board new` 도 쓴다.
pub fn depend_problem(ctx: &Ctx, id: Option<&str>, dep: &str) -> Result<Option<String>, PmError> {
    if !is_valid_ticket_id(dep) {
        return Ok(Some(format!("{dep} 는 티켓 번호가 아니다")));
    }
    if id == Some(dep) {
        return Ok(Some(format!("{dep} 는 자기 자신이라 먼저 끝낼 수 없다")));
    }
    Ok(match find_ticket_exact(&ctx.home, dep)? {
        Some((status, _)) => (status == DISCARDED).then(|| format!("{dep} 는 버린 티켓이라 먼저 끝낼 수 없다")),
        None => Some(match ticket_now(&ctx.home, ctx.out, dep)? {
            Some(now) => format!("{dep} 는 지난 번호다. 지금 번호는 {now} 다"),
            None => format!("{dep} 티켓이 없다"),
        }),
    })
}

// ── 읽은 티켓 ───────────────────────────────────────────────────────────────

struct Ticket {
    id: String,
    status: String,
    path: PathBuf,
    fm: Value,
    body: String,
}

/// 계획 하나가 함께 보는 것.
struct Look {
    records: Records,
    caller: Option<SessionRow>,
}

impl Look {
    fn new(ctx: &Ctx) -> Result<Look, PmError> {
        Ok(Look { records: records_now(ctx)?, caller: caller(&ctx.home, ctx.env)? })
    }

    /// 번호마다 티켓을 읽는다. 없거나 `judge` 가 막은 것은 까닭을 `fix` 에 적고 뺀다.
    fn take(&self, ctx: &Ctx, ids: &[String], edits: &mut Edits, fix: &mut Fix, judge: &dyn Fn(&Ticket) -> Result<Option<String>, PmError>) -> Result<Vec<Ticket>, PmError> {
        let mut found: Vec<Ticket> = Vec::new();
        for id in ids.iter().collect::<BTreeSet<_>>() {
            let (status, path) = match find_ticket_for_mutation(&ctx.home, id) {
                Ok(found) => found,
                Err(FindTicketError::NotFound(_)) => {
                    fix.blocked.push((id.clone(), "그런 티켓이 없다. 번호 보기: `pm board list`".to_string()));
                    continue;
                }
                Err(FindTicketError::Duplicate(why)) => {
                    fix.blocked.push((id.clone(), why.strip_prefix("멈춤: ").unwrap_or(&why).to_string()));
                    continue;
                }
                Err(FindTicketError::Engine(error)) => return Err(error.into()),
            };
            let (fm, body) = read_ticket(edits, &ctx.home, &path)?;
            let ticket = Ticket { id: id.clone(), status, path, fm, body };
            match judge(&ticket)? {
                Some(why) => fix.blocked.push((id.clone(), why)),
                None => found.push(ticket),
            }
        }
        Ok(found)
    }

    fn may(&self, ctx: &Ctx, ticket: &Ticket, act: Act) -> Result<Option<String>, PmError> {
        may_fix(ctx, &self.records, self.caller.as_ref(), &ticket.id, &ticket.status, &ticket.fm, act)
    }
}

/// 사람에게 보일 바뀐 칸의 줄. 한 장짜리 묶음은 묶음이 없는 것으로 보인다.
pub(crate) fn changed_lines(before: &Value, after: &Value) -> Vec<String> {
    let real = |value: Option<Value>| value.filter(|value| !value.as_str().is_some_and(|cluster| is_auto_cluster_id(cluster).is_some()));
    let empty = |value: &Option<Value>| value.as_ref().is_none_or(|value| *value == Value::Null);
    let pick = |mut change: FieldChange| {
        if change.key == "cluster" {
            (change.before, change.after) = (real(change.before), real(change.after));
        }
        let quiet = QUIET_KEYS.contains(&change.key.as_str()) || (change.key == "disposition_reason" && empty(&change.after));
        (!quiet && change.before != change.after && !(empty(&change.before) && empty(&change.after))).then(|| change_line(&change))
    };
    field_changes(before, after).into_iter().filter_map(pick).collect()
}

// ── 묶음 ────────────────────────────────────────────────────────────────────

/// 편집이 보는 묶음 기록. 없으면 None.
fn cluster_now(ctx: &Ctx, edits: &mut Edits, cluster: &str) -> Result<Option<Value>, PmError> {
    let path = cluster_record_path(&ctx.home, cluster);
    if edits.read(&path)?.is_none() {
        return Ok(None);
    }
    Ok(Some(read_ticket(edits, &ctx.home, &path)?.0))
}

/// 멤버를 한 묶음에서 다른 묶음으로. `to` 가 None 이면 빼기만 하고, 열린 티켓은 한 장짜리 묶음이 된다. 멤버가 없어진 기록은 지운다. 떠난 묶음의
/// 이름을 돌려준다(한 장짜리였으면 None). `cluster new` 도 쓴다.
pub fn move_member(ctx: &Ctx, edits: &mut Edits, fm: &mut Value, id: &str, status: &str, to: Option<&str>) -> Result<Option<String>, PmError> {
    let owner = cluster_of_record(&ctx.home, id, ctx.out)?;
    let alone = format!("{CLUSTER_ID_PREFIX}{id}");
    let wanted = to.map(str::to_string).or_else(|| (status != DRAFT).then(|| alone.clone()));
    let left = owner.filter(|owner| Some(owner) != wanted.as_ref());
    if let Some(mut record) = left.as_deref().map(|left| cluster_now(ctx, edits, left)).transpose()?.flatten() {
        let members: Vec<String> = cluster_tickets(&record).into_iter().filter(|member| member != id).collect();
        if members.is_empty() {
            edits.remove(&cluster_record_path(&ctx.home, left.as_deref().expect("방금 읽었다")))?;
        } else {
            set_key(&mut record, "tickets", texts(&members));
            write_cluster(edits, &ctx.home, &record)?;
        }
    }
    match &wanted {
        None => {
            if fm.get("cluster").is_some() {
                set_key(fm, "cluster", Value::Null);
            }
        }
        Some(wanted) => {
            let record = cluster_now(ctx, edits, wanted)?;
            let mut members = record.as_ref().map(cluster_tickets).unwrap_or_default();
            if !members.iter().any(|member| member == id) {
                members.push(id.to_string());
                let mut record = record.unwrap_or_else(|| new_cluster_fm(wanted, &[], None, None, None));
                set_key(&mut record, "tickets", texts(&members));
                write_cluster(edits, &ctx.home, &record)?;
            }
            set_key(fm, "cluster", text(wanted));
        }
    }
    Ok(left.filter(|left| is_auto_cluster_id(left).is_none()))
}

/// 묶음마다 빠진 티켓과 남은 것의 줄.
pub fn left_lines(ctx: &Ctx, edits: &mut Edits, left: &BTreeMap<String, Vec<String>>) -> Result<Vec<String>, PmError> {
    let mut lines = Vec::new();
    for (cluster, ids) in left {
        let rest = match cluster_now(ctx, edits, cluster)? {
            Some(record) => format!("남은 멤버 {}", cluster_tickets(&record).join(", ")),
            None => match load_cluster(&ctx.home, cluster, ctx.out)?.map(|record| field(&record, BRANCH_KEY)).filter(|branch| !branch.is_empty()) {
                Some(branch) => format!("남은 멤버가 없어 묶음을 지운다. 브랜치 {branch} 은 남는다"),
                None => "남은 멤버가 없어 묶음을 지운다".to_string(),
            },
        };
        lines.push(format!("묶음 {cluster} 에서 뺌: {} ({rest})", ids.join(", ")));
    }
    Ok(lines)
}

/// 옮겨 갈 묶음. 없거나 닫혔거나 리뷰가 도는 중이면 거절이다.
fn target_cluster(ctx: &Ctx, look: &Look, name: &str) -> Result<String, PmError> {
    let cluster = cluster_id_for_name(name);
    let record = load_cluster(&ctx.home, &cluster, ctx.out)?.filter(|_| is_auto_cluster_id(&cluster).is_none());
    if record.is_none() {
        let mut found = Vec::new();
        for name in listed_names(&clusters_dir(&ctx.home)).map_err(EngineError::from)? {
            let Some(name) = name.strip_suffix(".md").filter(|name| is_auto_cluster_id(name).is_none()) else { continue };
            found.extend(load_cluster(&ctx.home, name, ctx.out)?.filter(is_open).map(|_| name.to_string()));
        }
        found.sort();
        let found = if found.is_empty() { "없음. 만들기: `pm board cluster new <이름> --tickets <티켓,…> --task <task>`".to_string() } else { found.join(", ") };
        return Err(stopped(format!("묶음 {cluster} 이 없다. 열린 묶음: {found}")));
    }
    match cluster_problem(ctx, &look.records, look.caller.as_ref(), &cluster)? {
        Some(why) => Err(stopped(why)),
        None => Ok(cluster),
    }
}

fn is_open(record: &Value) -> bool {
    matches!(field(record, "status").as_str(), "" | CLUSTER_STATUS_OPEN)
}

/// 있는 묶음에 티켓을 더할 수 없는 까닭. 끝난 묶음과, 전체를 맡은 세션이 있는 묶음이다.
pub(crate) fn cluster_problem(ctx: &Ctx, records: &Records, caller: Option<&SessionRow>, cluster: &str) -> Result<Option<String>, PmError> {
    if load_cluster(&ctx.home, cluster, ctx.out)?.is_some_and(|record| !is_open(&record)) {
        return Ok(Some(format!("묶음 {cluster} 은 끝났거나 끝내는 중이라 티켓을 더할 수 없다")));
    }
    let working = workers(records, "", cluster);
    Ok((!working.is_empty()).then(|| format!("{} 가 묶음 {cluster} 전체를 보는 중이라 티켓을 더할 수 없다. 먼저 거둔다: {}", names(&working), end_commands(caller, &working))))
}

// ── 고치기 ──────────────────────────────────────────────────────────────────

/// 주지 않은 칸은 그대로 둔다. `cluster` 의 안쪽 None 은 묶음에서 빼는 것이다.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TicketEdit {
    pub title: Option<String>,
    pub move_to: Option<String>,
    pub depends: Option<ListEdit>,
    pub touches: Option<ListEdit>,
    pub tags: Option<ListEdit>,
    pub tier: Option<String>,
    pub design: Option<String>,
    pub estimate: Option<String>,
    pub cluster: Option<Option<String>>,
}

pub fn plan_edit(ctx: &Ctx, ids: &[String], edit: &TicketEdit, edits: &mut Edits) -> Result<Fix, PmError> {
    let look = Look::new(ctx)?;
    let mut fix = Fix::default();
    let new_owner = match &edit.move_to {
        Some(task) if !look.records.tasks.iter().any(|row| row.name == *task) => {
            let tasks: Vec<&str> = look.records.tasks.iter().map(|row| row.name.as_str()).collect();
            let found = if tasks.is_empty() { "없음. 만들기: `pm config task new <이름>`".to_string() } else { tasks.join(", ") };
            return Err(stopped(format!("task {task} 이 없다. 있는 task: {found}")));
        }
        Some(task) => identity_tag(&ctx.home, ctx.env, ctx.git, Some(task), None)?,
        None => None,
    };
    let cluster = match &edit.cluster {
        Some(Some(name)) => Some(Some(target_cluster(ctx, &look, name)?)),
        Some(None) => Some(None),
        None => None,
    };
    if let Some(ListEdit::Set(wanted) | ListEdit::Change { add: wanted, .. }) = &edit.depends {
        let mut problems = Vec::new();
        for dep in wanted {
            problems.extend(depend_problem(ctx, None, dep)?);
        }
        if !problems.is_empty() {
            return Err(stopped(problems.join("\n")));
        }
    }
    let moves = edit.move_to.is_some() || cluster.is_some();
    // 빼기만 하는 고침은 이미 잘못된 선행을 고치는 것이라 막지 않는다.
    let adds = matches!(&edit.depends, Some(ListEdit::Set(wanted) | ListEdit::Change { add: wanted, .. }) if !wanted.is_empty());
    let depends_after = |fm: &Value| edit.depends.as_ref().map(|depends| depends.apply(&list_field(fm, "depends_on")));
    let alone = |fm: &Value| matches!(field(fm, "cluster").as_str(), cluster if cluster.is_empty() || is_auto_cluster_id(cluster).is_some());
    let mut tickets = look.take(ctx, ids, edits, &mut fix, &|ticket| {
        if adds && depends_after(&ticket.fm).is_some_and(|depends| depends.contains(&ticket.id)) {
            return depend_problem(ctx, Some(&ticket.id), &ticket.id);
        }
        // 이미 그 자리에 있는 티켓은 옮기지 않는다.
        let there = |key: &str, wanted: &str| field(&ticket.fm, key) == wanted;
        // 잡은 티켓은 잡은 쪽의 것이다. 만든 쪽만 보면 다른 task 가 잡은 것을 그대로라고 한다.
        let (_, held_by) = owner(&look.records, &ticket.status, &ticket.fm);
        let stays = new_owner.as_deref().is_none_or(|owner| there("created_by", owner) && edit.move_to.as_ref() == Some(&held_by))
            && cluster.as_ref().is_none_or(|cluster| match cluster {
                Some(cluster) => there("cluster", cluster),
                None => alone(&ticket.fm),
            });
        look.may(ctx, ticket, if moves && !stays { Act::Move } else { Act::Fields })
    })?;
    if adds {
        drop_cycles(ctx, &mut tickets, &mut fix, &depends_after)?;
    }
    let going: BTreeSet<String> = tickets.iter().map(|ticket| ticket.id.clone()).collect();
    let mut left: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let (mut renames, mut same) = (Vec::new(), Vec::new());
    for ticket in &tickets {
        let (id, mut fm, mut body) = (&ticket.id, ticket.fm.clone(), ticket.body.clone());
        if let Some(title) = &edit.title {
            set_key(&mut fm, "title", text(title));
            body = retitled(&body, id, title);
        }
        for (key, change) in [("depends_on", &edit.depends), ("touches", &edit.touches), ("tags", &edit.tags)] {
            let Some(change) = change else { continue };
            let now = list_field(&fm, key);
            let mut new = change.apply(&now);
            if key == "touches" {
                // 고칠 파일이 없는 티켓은 `none` 을 적는다. 빈 목록은 아직 적지 않은 것이다.
                new.retain(|path| path != NO_FILES);
                if new.is_empty() {
                    new.push(NO_FILES.to_string());
                }
            }
            if new != now {
                set_key(&mut fm, key, texts(&new));
            }
        }
        for (key, value) in [("tier", &edit.tier), ("design", &edit.design), ("estimate", &edit.estimate)] {
            if let Some(value) = value {
                set_key(&mut fm, key, text(value));
            }
        }
        if let Some(owner) = new_owner.as_ref().filter(|owner| field(&fm, "created_by") != **owner) {
            set_key(&mut fm, "created_by", text(owner));
            // 묶음의 모두가 함께 가면 묶음도 그대로다.
            let declared = field(&fm, "cluster");
            let together = load_cluster(&ctx.home, &declared, ctx.out)?.is_none_or(|record| cluster_tickets(&record).iter().all(|member| going.contains(member)));
            if cluster.is_none() && !declared.is_empty() && !together {
                if let Some(cluster) = move_member(ctx, edits, &mut fm, id, &ticket.status, None)? {
                    left.entry(cluster).or_default().push(id.clone());
                }
            }
        }
        if let Some(cluster) = cluster.as_ref().filter(|cluster| cluster.is_some() || !alone(&fm)) {
            if let Some(cluster) = move_member(ctx, edits, &mut fm, id, &ticket.status, cluster.as_deref())? {
                left.entry(cluster).or_default().push(id.clone());
            }
        }
        if fm == ticket.fm && body == ticket.body {
            same.push(id.as_str());
            continue;
        }
        let shown = if cluster.is_some() { fm.clone() } else { without_cluster_change(&fm, &ticket.fm) };
        fix.changes.extend(changed_lines(&ticket.fm, &shown).into_iter().map(|line| (id.clone(), line)));
        let path = match &edit.title {
            Some(title) => ticket.path.with_file_name(format!("{id}-{}.md", slugify(title))),
            None => ticket.path.clone(),
        };
        if path != ticket.path {
            let stem = |path: &Path| path.file_stem().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            fix.stems.push((id.clone(), stem(&ticket.path), stem(&path)));
            edits.write_text_like(&ticket.path, &path, &ticket_document(&fm, &body, "\n"))?;
            edits.remove(&ticket.path)?;
            renames.push((ticket.path.clone(), path));
        } else {
            write_ticket(edits, &path, &fm, &body)?;
        }
        let working = workers(&look.records, id, &field(&fm, "cluster"));
        if !working.is_empty() {
            let tell = look.caller.as_ref().map(|_| format!(". 바뀐 것을 알린다: {}", working.iter().map(|(name, _)| format!("`pm session send {name} '<글>'`")).collect::<Vec<_>>().join(", ")));
            fix.notes.push(format!("{} 가 {id} 를 일하는 중이다{}", names(&working), tell.unwrap_or_default()));
        }
    }
    if !same.is_empty() {
        fix.notes.insert(0, format!("이미 그 값이라 바꾸지 않는다: {}", same.join(", ")));
    }
    refuse_occupied(&ctx.home, &renames)?;
    fix.also.extend(left_lines(ctx, edits, &left)?);
    if !fix.stems.is_empty() {
        fix.also.extend(fix.stems.iter().map(|(_, old, new)| format!("파일 이름: {old}.md → {new}.md")));
        let stems = fix.stems.clone();
        fix.also.extend(plan_names(ctx, Place::Board, &stems, edits)?);
    }
    Ok(fix)
}

/// 묶음의 줄이 따로 나오는 고침에서 `cluster` 칸을 앞의 것으로 둔 머리말.
fn without_cluster_change(after: &Value, before: &Value) -> Value {
    let mut shown = after.clone();
    match before.get("cluster") {
        Some(cluster) => set_key(&mut shown, "cluster", cluster.clone()),
        None => pop_key(&mut shown, "cluster"),
    }
    shown
}

/// 선행을 고친 뒤 돌고 도는 티켓을 뺀다.
fn drop_cycles(ctx: &Ctx, tickets: &mut Vec<Ticket>, fix: &mut Fix, depends_after: &dyn Fn(&Value) -> Option<Vec<String>>) -> Result<(), PmError> {
    let (mut ids, mut depends) = (Vec::new(), Vec::new());
    for (_, path) in ticket_paths(ctx, &STATUS_DIRS)? {
        let Some((fm, _)) = load_ticket_soft(&ctx.home, &path, ctx.out) else { continue };
        ids.push(field(&fm, "id"));
        depends.push(list_field(&fm, "depends_on"));
    }
    loop {
        let now: HashMap<&str, Vec<String>> = tickets.iter().filter_map(|ticket| Some((ticket.id.as_str(), depends_after(&ticket.fm)?))).collect();
        let at: HashMap<&str, usize> = ids.iter().enumerate().map(|(at, id)| (id.as_str(), at)).collect();
        let graph: Vec<Vec<usize>> = ids.iter().zip(&depends).map(|(id, before)| now.get(id.as_str()).unwrap_or(before).iter().filter_map(|dep| at.get(dep.as_str()).copied()).collect()).collect();
        let found = find_cycles(&graph).into_iter().find_map(|cycle| {
            let id = cycle.iter().map(|at| &ids[*at]).find(|id| now.contains_key(id.as_str()))?.clone();
            Some((id, cycle.iter().map(|at| ids[*at].as_str()).collect::<Vec<_>>().join(" → ")))
        });
        let Some((id, cycle)) = found else { return Ok(()) };
        tickets.retain(|ticket| ticket.id != id);
        fix.blocked.push((id, format!("먼저 끝낼 티켓이 돌고 돈다: {cycle}")));
    }
}

/// 바뀐 파일 이름을 적은 글을 고치고 고친 곳의 수를 한 줄로 준다. board 와 PM 홈이 함께 쓴다.
pub fn plan_names(ctx: &Ctx, place: Place, stems: &[(String, String, String)], edits: &mut Edits) -> Result<Vec<String>, PmError> {
    if stems.is_empty() {
        return Ok(Vec::new());
    }
    let words = Words::stems(stems);
    let mut files: BTreeSet<PathBuf> = match place {
        Place::Home => home_documents(ctx)?.into_iter().collect(),
        Place::Board => {
            let shipped = shipped(&ctx.home)?;
            files_under(&tickets_dir(&ctx.home))?.into_iter().filter(|path| has_markdown_name(path) && !shipped.iter().any(|entry| path.starts_with(entry))).collect()
        }
    };
    // 이름이 바뀐 티켓 자신의 글은 아직 없는 새 자리에 있다.
    if place == Place::Board {
        files.extend(edits.changed_files());
    }
    let (mut count, mut changed, mut named) = (0, 0, Vec::new());
    for path in files {
        let text = if exists(&path).map_err(EngineError::from)? { document_text(edits, &path)? } else { edits.read_text(&path)?.unwrap_or_default() };
        if !stems.iter().any(|(_, old, _)| text.contains(old.as_str())) {
            continue;
        }
        let mut places = Places::default();
        let new = words.document(&text, &mut places);
        if places.changed > 0 {
            named.push((path, places.changed, new));
        }
    }
    // 추적하지 않는 문서는 올릴 수 없어 그대로 둔다.
    let paths: Vec<PathBuf> = named.iter().map(|(path, ..)| path.clone()).filter(|_| place == Place::Home).collect();
    let ignored = edits.ignored(ctx.git, &paths)?;
    for (path, places, new) in named.into_iter().filter(|(path, ..)| !ignored.contains(path)) {
        count += places;
        changed += 1;
        edits.write(&path, new.into_bytes())?;
    }
    let shown = if place == Place::Board { "티켓과 라운드" } else { "PM 홈 문서" };
    let mut lines = Vec::new();
    lines.extend((count > 0).then(|| format!("그 파일 이름을 적은 곳: {shown} {count}곳 (파일 {changed}개)")));
    lines.extend((!ignored.is_empty()).then(|| format!("git 이 무시하는 문서라 옛 파일 이름을 그대로 둔다: {}", ignored.iter().map(|path| rel_to_repo(&ctx.home, path).replace('\\', "/")).collect::<Vec<_>>().join(", "))));
    Ok(lines)
}

// ── 버리기와 다시 열기 ──────────────────────────────────────────────────────

/// `from` 이 (거쳐서라도) `target` 을 기다리는가.
pub(crate) fn waits_on(ctx: &Ctx, from: &str, target: &str) -> Result<bool, PmError> {
    let (mut seen, mut next) = (BTreeSet::new(), vec![from.to_string()]);
    while let Some(id) = next.pop() {
        if id == target {
            return Ok(true);
        }
        if !seen.insert(id.clone()) {
            continue;
        }
        if let Some((_, path)) = find_ticket_exact(&ctx.home, &id)? {
            next.extend(list_field(&load_ticket_mapping(&ctx.home, &path)?.0, "depends_on"));
        }
    }
    Ok(false)
}

/// `T-0012, T-0013, T-0014 외 2장`
pub(crate) fn shown_ids(ids: &[String]) -> String {
    const SHOWN: usize = 3;
    let more = if ids.len() > SHOWN { format!(" 외 {}장", ids.len() - SHOWN) } else { String::new() };
    ids.iter().take(SHOWN).cloned().collect::<Vec<_>>().join(", ") + &more
}

/// 버린다. `into` 가 있으면 그 티켓들이 이어받은 것이고, 버리는 티켓을 기다리던 티켓도 함께 고친다.
pub fn plan_discard(ctx: &Ctx, ids: &[String], into: &[String], reason: &str, edits: &mut Edits) -> Result<Fix, PmError> {
    let look = Look::new(ctx)?;
    let mut fix = Fix::default();
    let mut problems = Vec::new();
    for taker in into {
        if ids.contains(taker) {
            problems.push(format!("{taker} 는 이번에 버리는 티켓이라 이어받을 수 없다"));
            continue;
        }
        problems.extend(match find_ticket_exact(&ctx.home, taker)? {
            Some((status, _)) => (status == DISCARDED).then(|| format!("{taker} 는 버린 티켓이라 이어받을 수 없다")),
            None => Some(format!("{taker} 티켓이 없다")),
        });
    }
    if !problems.is_empty() {
        return Err(stopped(problems.join("\n")));
    }
    let unnamed: Vec<&str> = into.iter().map(String::as_str).filter(|taker| !reason.contains(taker)).collect();
    let reason = if unnamed.is_empty() { reason.to_string() } else { format!("{reason} ({} 에 합침)", unnamed.join(", ")) };
    let disposition = if into.is_empty() { DISPOSITION_DROPPED } else { DISPOSITION_MERGED };
    let tickets = look.take(ctx, ids, edits, &mut fix, &|ticket| look.may(ctx, ticket, Act::Discard))?;
    let gone: Vec<String> = tickets.iter().map(|ticket| ticket.id.clone()).collect();
    for ticket in &tickets {
        let mut fm = ticket.fm.clone();
        for (key, value) in [("status", DISCARDED), ("disposition", disposition), ("disposition_reason", &reason), ("discarded_from", &ticket.status)] {
            set_key(&mut fm, key, text(value));
        }
        let note = format!("\n## Discarded\n{disposition} — {reason} — {}\n", now_utc(ctx.clock));
        move_ticket_edit(edits, &ticket.path, DISCARDED, &fm, &format!("{}{note}", ticket.body))?;
        fix.changes.extend(changed_lines(&ticket.fm, &fm).into_iter().map(|line| (ticket.id.clone(), line)));
        let (out, said) = Out::capture();
        discard_round_pending_notice(&ctx.home, &out, &ticket.id)?;
        fix.notes.extend(said.lines().into_iter().map(|(_, line)| format!("{}: {}", ticket.id, line.trim_start_matches(['ⓘ', ' ']))));
    }
    let mut rewritten = HashMap::new();
    for (_, path, fm) in waiting_for(ctx, &gone)? {
        let id = field(&fm, "id");
        // 함께 버리는 티켓의 글은 벌써 옮겼다.
        if gone.contains(&id) {
            continue;
        }
        let (fm, body) = read_ticket(edits, &ctx.home, &path)?;
        let mut depends: Vec<String> = list_field(&fm, "depends_on").into_iter().filter(|dep| !gone.contains(dep)).collect();
        for taker in into {
            // 이어받은 티켓이 이 티켓을 기다리면 돌고 돈다. 그때는 빼기만 한다.
            if !depends.contains(taker) && !waits_on(ctx, taker, &id)? {
                depends.push(taker.clone());
            }
        }
        let mut new = fm.clone();
        set_key(&mut new, "depends_on", texts(&depends));
        write_ticket(edits, &path, &new, &body)?;
        fix.also.extend(changed_lines(&fm, &new).into_iter().map(|line| format!("{id} {line}")));
        rewritten.insert(id, edits.read_text(&path)?.unwrap_or_default());
    }
    let places = mentions(ctx, &gone)?;
    for id in &gone {
        // 함께 버리는 티켓이 적은 것과, 방금 선행을 고쳐 없어진 것은 세지 않는다.
        let stays = |mention: &&Mention| {
            let Some(ticket) = &mention.ticket else { return true };
            let gone_now = mention.path.contains(&format!("/{ticket}-")) && rewritten.get(ticket).is_some_and(|text: &String| !text.contains(id.as_str()));
            !gone.contains(ticket) && !gone_now
        };
        let named: Vec<Mention> = places.get(id).into_iter().flatten().filter(stays).cloned().collect();
        if !named.is_empty() {
            fix.also.push(format!("{id} 를 적은 글은 그대로 둔다: {}. 보기: `pm board show {id} --links`", counted(ctx, &named)));
        }
    }
    fix.subject = format!("{} ({disposition}: {reason})", shown_ids(&gone));
    Ok(fix)
}

/// 끝났거나 버린 티켓을 다시 연다. 버리며 고친 다른 티켓의 선행은 그대로 둔다(그것까지 돌리는 것은 `pm undo` 다).
pub fn plan_reopen(ctx: &Ctx, ids: &[String], reason: &str, edits: &mut Edits) -> Result<Fix, PmError> {
    let look = Look::new(ctx)?;
    let mut fix = Fix::default();
    let ended = |ticket: &Ticket| Ok((!TERMINAL_STATUS_DIRS.contains(&ticket.status.as_str())).then(|| format!("끝나지 않은 티켓이라 다시 열 것이 없다 ({})", ticket.status)));
    let tickets = look.take(ctx, ids, edits, &mut fix, &ended)?;
    for ticket in &tickets {
        let (id, mut fm) = (&ticket.id, ticket.fm.clone());
        let dest = if field(&fm, "discarded_from") == DRAFT { DRAFT } else { OPEN };
        set_key(&mut fm, "status", text(dest));
        for key in ["completed_at", "claimed_by", "claimed_at"] {
            set_key(&mut fm, key, Value::Null);
        }
        for key in ["claimed_rev", "disposition", "disposition_reason", "discarded_from"] {
            pop_key(&mut fm, key);
        }
        // 그 사이 버렸거나 없어진 선행은 뺀다. 남기면 끝나지 않을 것을 기다린다.
        let (depends, mut live) = (list_field(&fm, "depends_on"), Vec::new());
        for dep in &depends {
            if tickets.iter().any(|ticket| ticket.id == *dep) || depend_problem(ctx, Some(id), dep)?.is_none() {
                live.push(dep.clone());
            }
        }
        if live != depends {
            set_key(&mut fm, "depends_on", texts(&live));
        }
        // 열린 티켓은 언제나 묶음에 든다. 담은 기록이 있으면 그것이고, 없으면 한 장짜리를 만든다.
        if dest == OPEN && field(&fm, "cluster").is_empty() {
            let owner = cluster_of_record(&ctx.home, id, ctx.out)?;
            move_member(ctx, edits, &mut fm, id, dest, owner.as_deref())?;
        }
        let note = format!("\n## Reopened\n{reason} — {} (이전 상태 {}/)\n", now_utc(ctx.clock), ticket.status);
        move_ticket_edit(edits, &ticket.path, dest, &fm, &format!("{}{note}", ticket.body))?;
        fix.changes.extend(changed_lines(&ticket.fm, &fm).into_iter().map(|line| (id.clone(), line)));
    }
    let opened: Vec<String> = tickets.iter().map(|ticket| ticket.id.clone()).collect();
    fix.subject = format!("{} ({reason})", shown_ids(&opened));
    Ok(fix)
}

// ── 쓰던 글 ─────────────────────────────────────────────────────────────────

/// 고치는 파일 가운데 PM 이 쓰던 글이 있는 것의 알림. 그 글은 고침의 앞 커밋으로 함께 올라간다.
pub fn drafts_note(ctx: &Ctx, place: Place, edits: &Edits) -> Result<Option<String>, PmError> {
    let files = being_edited(ctx, place, edits)?;
    Ok((!files.is_empty()).then(|| format!("쓰던 글도 함께 올라간다(따로 커밋해서 되돌려도 남는다): {}", files.join(", "))))
}

/// 파일의 티켓 번호. 티켓 파일이 아니면 None.
pub(crate) fn ticket_id_at(ctx: &Ctx, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(tickets_dir(&ctx.home)).ok()?;
    let mut parts = rel.iter().map(|part| part.to_string_lossy());
    let (status, name) = (parts.next()?, parts.next()?);
    (STATUS_DIRS.contains(&status.as_ref()) && parts.next().is_none()).then(|| ticket_id_from_filename(&name)).flatten()
}
