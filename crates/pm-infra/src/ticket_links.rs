//! 티켓이 가리키는 것과 티켓을 가리키는 것. 관계는 머리말의 칸에서, 적은 곳은 글에서 찾는다. 지난 번호는 지금 티켓을 가리킨다.

use crate::cluster_store::cluster_members;
use crate::ctx::Ctx;
use crate::fs::read_bytes;
use crate::paths::{decisions_dir, rel_to_repo, tickets_dir, wiki_dir};
use crate::pool_store::Records;
use crate::rename::{files_under, has_markdown_name, home_documents, shipped};
use crate::stores::{rounds_dir, rounds_dir_for_ticket};
use crate::ticket_store::{canonical_ticket_id, clusters_dir, find_ticket_exact, former_ids, load_ticket_mapping, load_ticket_soft, sorted_glob};
use pm_core::cluster_rules::is_auto_cluster_id;
use pm_core::exit::{EngineError, PmError};
use pm_core::rename_rules::{former_names, named_tickets};
use pm_core::ticket_rules::{is_valid_ticket_id, ticket_id_from_filename, ACTIVE_STATUS_DIRS, STATUS_DIRS};
use pm_pycompat::pyfmt::{py_str, py_strip};
use pm_pycompat::pyjson::JValue;
use pm_pycompat::pyyaml::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

const DISCARDED: &str = "discarded";
/// 적은 곳에 보이는 줄의 길이.
const SHOWN_LINE: usize = 120;

/// 비지 않은 글 칸.
pub(crate) fn field(fm: &Value, key: &str) -> String {
    fm.get(key).filter(|value| value.truthy()).map(|value| py_strip(&py_str(value)).to_string()).unwrap_or_default()
}

/// 목록 칸. 목록이 아니면 빈 목록이다.
pub(crate) fn list_field(fm: &Value, key: &str) -> Vec<String> {
    match fm.get(key) {
        Some(Value::Seq(items)) => items.iter().map(py_str).collect(),
        _ => Vec::new(),
    }
}

// ── 티켓 한 장의 값 ─────────────────────────────────────────────────────────

/// 티켓 한 장의 값. `list --json` 과 `show --json` 이 함께 쓴다. 없는 티켓을 가리킨 것이면 `status` 가 빈 글이다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub id: String,
    pub title: String,
    pub status: String,
    pub task: String,
    pub user: String,
    pub cluster: String,
    pub depends_on: Vec<String>,
    pub touches: Vec<String>,
    pub tags: Vec<String>,
    pub tier: String,
    pub design: String,
    pub estimate: String,
    pub created: String,
    pub formerly: Vec<String>,
    /// 버린 티켓의 까닭.
    pub ended: String,
}

/// 이 티켓의 (사용자, task). 잡기 전에는 만든 쪽, 잡은 뒤에는 잡은 쪽이다. 적혀 있지 않은 것은 빈 글이다.
pub(crate) fn owner(records: &Records, status: &str, fm: &Value) -> (String, String) {
    let claimed = field(fm, "claimed_by");
    let held = !matches!(status, "draft" | "open") && !claimed.is_empty();
    let text = if held { claimed } else { field(fm, "created_by") };
    match text.rsplit_once('/') {
        Some((user, task)) => (user.to_string(), records.task_now(task).to_string()),
        None if held => (String::new(), records.task_now(&text).to_string()),
        None => (text, String::new()),
    }
}

pub fn row(ctx: &Ctx, records: &Records, status: &str, fm: &Value, path: &Path) -> Result<Row, PmError> {
    let id = match field(fm, "id") {
        id if id.is_empty() => path.file_name().and_then(|name| ticket_id_from_filename(&name.to_string_lossy())).unwrap_or_default(),
        id => id,
    };
    let (user, task) = owner(records, status, fm);
    Ok(Row {
        id,
        title: field(fm, "title"),
        status: status.to_string(),
        task,
        user,
        cluster: field(fm, "cluster"),
        depends_on: list_field(fm, "depends_on"),
        touches: list_field(fm, "touches"),
        tags: list_field(fm, "tags"),
        tier: field(fm, "tier"),
        design: field(fm, "design"),
        estimate: field(fm, "estimate"),
        created: field(fm, "created"),
        formerly: former_names(fm).map_err(|why| EngineError::new("값 오류", format!("{}: {why}", rel_to_repo(&ctx.home, path))))?,
        ended: if status == DISCARDED { field(fm, "disposition_reason") } else { String::new() },
    })
}

fn texts(items: &[String]) -> JValue {
    JValue::Arr(items.iter().cloned().map(JValue::Str).collect())
}

impl Row {
    /// JSON 의 칸. 이름과 차례가 관리자 앱과의 약속이다.
    pub fn fields(&self) -> Vec<(String, JValue)> {
        let text = |text: &String| JValue::Str(text.clone());
        let fields = [
            ("id", text(&self.id)),
            ("title", text(&self.title)),
            ("status", text(&self.status)),
            ("task", text(&self.task)),
            ("user", text(&self.user)),
            ("cluster", text(&self.cluster)),
            ("depends_on", texts(&self.depends_on)),
            ("touches", texts(&self.touches)),
            ("tags", texts(&self.tags)),
            ("tier", text(&self.tier)),
            ("design", text(&self.design)),
            ("estimate", text(&self.estimate)),
            ("created", text(&self.created)),
            ("formerly", texts(&self.formerly)),
            ("ended", text(&self.ended)),
        ];
        fields.into_iter().map(|(key, value)| (key.to_string(), value)).collect()
    }

    /// 가리키는 티켓의 세 칸.
    pub fn link(&self) -> JValue {
        JValue::Obj(self.fields().into_iter().take(3).collect())
    }

    /// `T-0012 (open) 제목`
    pub fn line(&self) -> String {
        match self.status.as_str() {
            "" => format!("{} (없는 티켓)", self.id),
            status => format!("{} ({status}) {}", self.id, self.title),
        }
    }
}

/// 그 번호의 티켓. 없으면 번호만 든 것이다.
fn row_of(ctx: &Ctx, records: &Records, id: &str) -> Result<Row, PmError> {
    let Some((status, path)) = find_ticket_exact(&ctx.home, id)? else { return Ok(Row { id: id.to_string(), ..Row::default() }) };
    let (fm, _) = load_ticket_mapping(&ctx.home, &path)?;
    row(ctx, records, &status, &fm, &path)
}

// ── 관계 ────────────────────────────────────────────────────────────────────

/// 한 티켓의 관계. 티켓 파일만 읽는다. `taken_by` 는 버린 까닭에 적힌 티켓(합친 곳, 나눈 것)이다.
#[derive(Debug, Default)]
pub struct Relations {
    pub waits_for: Vec<Row>,
    pub waited_by: Vec<Row>,
    pub cluster_members: Vec<String>,
    pub taken_by: Vec<Row>,
}

/// 상태마다의 티켓 파일.
pub(crate) fn ticket_paths(ctx: &Ctx, statuses: &[&'static str]) -> Result<Vec<(&'static str, PathBuf)>, PmError> {
    let mut found = Vec::new();
    for status in statuses {
        found.extend(sorted_glob(&tickets_dir(&ctx.home).join(status), "T-*.md")?.into_iter().map(|path| (*status, path)));
    }
    Ok(found)
}

pub(crate) fn text_of(path: &Path) -> Result<String, PmError> {
    Ok(String::from_utf8_lossy(&read_bytes(path).map_err(EngineError::from)?).into_owned())
}

/// `ids` 의 하나를 먼저 끝낼 티켓으로 적은, 끝나지 않은 티켓의 (상태, 경로, 머리말).
pub(crate) fn waiting_for(ctx: &Ctx, ids: &[String]) -> Result<Vec<(&'static str, PathBuf, Value)>, PmError> {
    let mut found = Vec::new();
    for (status, path) in ticket_paths(ctx, &ACTIVE_STATUS_DIRS)? {
        // 머리말의 해석은 그 번호가 글에 있을 때만 한다.
        let text = text_of(&path)?;
        if !ids.iter().any(|id| text.contains(id.as_str())) {
            continue;
        }
        let Some((fm, _)) = load_ticket_soft(&ctx.home, &path, ctx.out) else { continue };
        if list_field(&fm, "depends_on").iter().any(|dep| ids.contains(dep)) {
            found.push((status, path, fm));
        }
    }
    Ok(found)
}

/// 버린 까닭에 적힌 번호들.
fn named_in_reason(reason: &str) -> Vec<String> {
    let words = reason.split(|character: char| !(character.is_ascii_alphanumeric() || character == '-' || character == '_'));
    let mut found: Vec<String> = Vec::new();
    for word in words.filter(|word| is_valid_ticket_id(word)) {
        if !found.iter().any(|known| known == word) {
            found.push(word.to_string());
        }
    }
    found
}

pub fn relations(ctx: &Ctx, records: &Records, id: &str) -> Result<Relations, PmError> {
    let Some((status, path)) = find_ticket_exact(&ctx.home, id)? else { return Ok(Relations::default()) };
    let (fm, _) = load_ticket_mapping(&ctx.home, &path)?;
    let mut found = Relations::default();
    for dep in list_field(&fm, "depends_on") {
        found.waits_for.push(row_of(ctx, records, &dep)?);
    }
    for (status, path, fm) in waiting_for(ctx, &[id.to_string()])? {
        found.waited_by.push(row(ctx, records, status, &fm, &path)?);
    }
    let cluster = field(&fm, "cluster");
    if !cluster.is_empty() && is_auto_cluster_id(&cluster).is_none() {
        found.cluster_members = cluster_members(&ctx.home, &cluster, ctx.out)?;
    }
    if status == DISCARDED {
        let former: HashMap<String, String> = former_ids(&ctx.home, ctx.out)?.into_iter().collect();
        for named in named_in_reason(&field(&fm, "disposition_reason")) {
            let mut taken = row_of(ctx, records, &named)?;
            if let Some(now) = former.get(&named).filter(|_| taken.status.is_empty()) {
                taken = row_of(ctx, records, now)?;
            }
            if !taken.status.is_empty() && taken.id != id {
                found.taken_by.push(taken);
            }
        }
    }
    Ok(found)
}

// ── 적은 곳 ─────────────────────────────────────────────────────────────────

/// 한 티켓을 적은 파일 하나. 첫 줄과 그 파일에서 적은 수.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mention {
    /// PM 홈 기준의 `/` 경로.
    pub path: String,
    pub line: usize,
    pub text: String,
    pub count: usize,
    /// 그 파일이 어느 티켓의 것인가(티켓 파일과 라운드).
    pub ticket: Option<String>,
}

impl Mention {
    pub fn json(&self) -> JValue {
        let number = |number: usize| JValue::Int(i128::try_from(number).expect("줄의 수다"));
        let fields = [
            ("path", JValue::Str(self.path.clone())),
            ("line", number(self.line)),
            ("text", JValue::Str(self.text.clone())),
            ("count", number(self.count)),
            ("ticket", self.ticket.clone().map_or(JValue::Null, JValue::Str)),
        ];
        JValue::Obj(fields.into_iter().map(|(key, value)| (key.to_string(), value)).collect())
    }
}

/// 티켓 파일이나 라운드 파일이 누구의 것인가.
pub(crate) fn ticket_of(ctx: &Ctx, path: &Path) -> Result<Option<String>, PmError> {
    let tickets = tickets_dir(&ctx.home);
    if let Ok(rel) = path.strip_prefix(rounds_dir(&tickets)) {
        return Ok(rel.iter().next().map(|folder| folder.to_string_lossy().into_owned()));
    }
    Ok(if path.starts_with(&tickets) { canonical_ticket_id(path)? } else { None })
}

/// 지난 번호마다의 지금 번호와, 지금 번호 자신. 다시 쓴 번호는 지금 티켓의 것이다.
fn known_numbers(ctx: &Ctx) -> Result<HashMap<String, String>, PmError> {
    let mut known: HashMap<String, String> = former_ids(&ctx.home, ctx.out)?.into_iter().collect();
    for (_, path) in ticket_paths(ctx, &STATUS_DIRS)? {
        known.extend(ticket_of(ctx, &path)?.map(|id| (id.clone(), id)));
    }
    Ok(known)
}

/// 티켓마다의 적은 곳. 글을 한 번만 훑는다. 지난 번호로 적은 곳도 든다. 그 티켓 자신의 글과 묶음 기록은 뺀다.
pub fn mentions(ctx: &Ctx, ids: &[String]) -> Result<BTreeMap<String, Vec<Mention>>, PmError> {
    let mut known = known_numbers(ctx)?;
    known.retain(|_, now| ids.contains(now));
    let (shipped, clusters) = (shipped(&ctx.home)?, clusters_dir(&ctx.home));
    let mut files: Vec<PathBuf> = files_under(&tickets_dir(&ctx.home))?;
    files.retain(|path| has_markdown_name(path) && !path.starts_with(&clusters) && !shipped.iter().any(|entry| path.starts_with(entry)));
    files.extend(home_documents(ctx)?);
    let mut found: BTreeMap<String, Vec<Mention>> = ids.iter().map(|id| (id.clone(), Vec::new())).collect();
    for path in files {
        let text = text_of(&path)?;
        let ticket = ticket_of(ctx, &path)?;
        let mut here: BTreeMap<String, (usize, usize)> = BTreeMap::new();
        for (at, now) in named_tickets(&text, &known) {
            here.entry(now).or_insert((at, 0)).1 += 1;
        }
        for (id, (at, count)) in here.into_iter().filter(|(id, _)| ticket.as_ref() != Some(id)) {
            let start = text[..at].rfind('\n').map_or(0, |end| end + 1);
            let line = text[start..].lines().next().unwrap_or_default().trim();
            let shown: String = line.chars().take(SHOWN_LINE).collect();
            found.entry(id).or_default().push(Mention {
                path: rel_to_repo(&ctx.home, &path).replace('\\', "/"),
                line: text[..at].matches('\n').count() + 1,
                text: if shown.len() < line.len() { shown + "…" } else { shown },
                count,
                ticket: ticket.clone(),
            });
        }
    }
    Ok(found)
}

/// 이 티켓의 글과 라운드가 적은 다른 티켓들(적힌 차례).
pub fn links_to(ctx: &Ctx, records: &Records, id: &str) -> Result<Vec<Row>, PmError> {
    let Some((_, path)) = find_ticket_exact(&ctx.home, id)? else { return Ok(Vec::new()) };
    let known = known_numbers(ctx)?;
    let rounds = rounds_dir_for_ticket(id, &tickets_dir(&ctx.home)).map_err(|error| EngineError::new("RoundsError", error.0))?;
    let mut seen: Vec<String> = Vec::new();
    for path in std::iter::once(path).chain(files_under(&rounds)?.into_iter().filter(|path| has_markdown_name(path))) {
        for (_, now) in named_tickets(&text_of(&path)?, &known) {
            if now != id && !seen.contains(&now) {
                seen.push(now);
            }
        }
    }
    seen.iter().map(|now| row_of(ctx, records, now)).collect()
}

/// 적은 곳의 갈래마다의 수. `티켓 3, 라운드 2, log 1`. 없으면 빈 글이다.
pub fn counted(ctx: &Ctx, mentions: &[Mention]) -> String {
    let under = |folder: PathBuf| rel_to_repo(&ctx.home, &folder).replace('\\', "/") + "/";
    let (rounds, decisions, log) = (under(rounds_dir(&tickets_dir(&ctx.home))), under(decisions_dir(&ctx.home)), under(wiki_dir(&ctx.home).join("log")));
    let kind = |mention: &Mention| match &mention.ticket {
        _ if mention.path.starts_with(&rounds) => "라운드",
        Some(_) => "티켓",
        None if mention.path.starts_with(&decisions) => "결정 기록",
        None if mention.path.starts_with(&log) => "log",
        None => "그 밖의 문서",
    };
    let counts = ["티켓", "라운드", "결정 기록", "그 밖의 문서", "log"].map(|name| (name, mentions.iter().filter(|mention| kind(mention) == name).count()));
    counts.iter().filter(|(_, count)| *count > 0).map(|(name, count)| format!("{name} {count}")).collect::<Vec<_>>().join(", ")
}
