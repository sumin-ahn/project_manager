//! 올린 결정 기록을 고치고 물리는 계획. 미리보기와 실행이 같은 함수를 부른다.
//!
//! 기록, 그것이 바꾸는 앞 기록, 색인을 함께 맞춘다. 물린 기록의 파일은 남아 번호가 다시 쓰이지 않는다.

use crate::adr_contradiction::{collect_reference_scope, default_scope_files, format_advisory, ScopeHit};
use crate::adr_issue::{find_target_file, readme_rule};
use crate::clock::today_local;
use crate::ctx::Ctx;
use crate::home_docs::spike_problem;
use crate::log_store::append_entry;
use crate::paths::{decisions_dir, display, log_file, rel_to_repo};
use crate::record_push::{committed_text, Edits, Place};
use crate::record_undo::{recent, short};
use crate::ticket_fix::{changed_lines, stopped, Fix};
use crate::ticket_links::{counted, field, list_field, ticket_of, Mention};
use pm_core::adr_rules::{
    adr_id, change_relation, changes_mission, drop_row, flow_list, front_list, parse_adr_num, split_frontmatter, summary_problem, update_row, update_summary, yaml_value, LifecycleVerb, Relation,
};
use pm_core::exit::{EngineError, PmError};
use pm_core::fix_rules::{brief, replace_once, retitled, split_front, ListEdit};
use pm_core::home_doc_rules::adr_blank_sections;
use pm_core::log_entries::build_log_entry;
use pm_core::markdown_text::{normalized_newlines, section_name, split_sections};
use pm_core::rename_rules::set_front;
use pm_pycompat::pyyaml::{safe_load, Value};
use std::path::{Path, PathBuf};

/// 머리말에서 고치는 칸의 차례. 없던 칸은 이 차례의 앞 칸 뒤에 든다.
const FIELDS: [&str; 7] = ["status", "scope", "amends", "supersedes", "refines", "related", "tags"];
/// 결정을 적는 절의 이름.
const DECISION: [&str; 2] = ["Decision", "결정"];
const DEPRECATED: &str = "deprecated";
/// 물린 커밋을 찾아보는 고침의 수.
const LOOK_BACK: usize = 200;
/// 여러 곳일 때 보이는 자리의 수.
pub(crate) const SHOWN_PLACES: usize = 10;

/// 주지 않은 칸은 그대로 둔다. 관계의 값은 `ADR-NNNN` 이다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AdrEdit {
    /// (옛 글, 새 글).
    pub text: Option<(String, String)>,
    pub title: Option<String>,
    pub status: Option<String>,
    pub amends: Option<ListEdit>,
    pub supersedes: Option<ListEdit>,
    pub refines: Option<ListEdit>,
    pub related: Option<ListEdit>,
    pub tags: Option<ListEdit>,
}

impl AdrEdit {
    /// 상태나 다른 결정과의 관계를 바꾸는가.
    fn changes_standing(&self) -> bool {
        self.status.is_some() || self.amends.is_some() || self.supersedes.is_some() || self.refines.is_some()
    }
}

/// 결정 기록 한 장.
struct Record {
    path: PathBuf,
    id: String,
    text: String,
    front: Value,
}

fn take(ctx: &Ctx, number: u64, edits: &mut Edits) -> Result<Record, PmError> {
    let id = adr_id(number);
    let missing = || stopped(format!("{id} 가 없다. 있는 것은 {} 에 있다", rel_to_repo(&ctx.home, &index_path(ctx))));
    let path = find_target_file(&decisions_dir(&ctx.home), number)?.ok_or_else(missing)?;
    let text = edits.read_text(&path)?.ok_or_else(missing)?;
    let front = front_of(&id, &text)?;
    Ok(Record { path, id, text, front })
}

fn front_of(id: &str, text: &str) -> Result<Value, EngineError> {
    let broken = |why: &str| EngineError::new("값 오류", format!("{id} 의 머리말을 읽지 못했다{why}"));
    let (front, _) = split_frontmatter(text).ok_or_else(|| broken(""))?;
    match safe_load(front).map_err(|error| broken(&format!(": {error}")))? {
        front @ Value::Map(_) => Ok(front),
        _ => Err(broken("")),
    }
}

/// 바뀜을 견줄 바탕. 손으로 고쳐 둔 것이 딸려 가지 않게 마지막 커밋의 글이고, 커밋한 적이 없으면 지금 글이다.
pub(crate) fn recorded_text(ctx: &Ctx, path: &Path) -> Result<Option<String>, PmError> {
    match committed_text(ctx, Place::Home, path)? {
        Some(text) => Ok(Some(normalized_newlines(&text))),
        None => Edits::in_repo(&ctx.home.root).read_text(path),
    }
}

/// `edits` 가 상태나 관계를 바꾸는 미션 범위의 기록. 다른 기록의 관계를 따라 바뀌는 것도 든다. `ADR-NNNN "제목"` 꼴이다.
pub fn changed_missions(ctx: &Ctx, edits: &mut Edits) -> Result<Vec<String>, PmError> {
    let decisions = decisions_dir(&ctx.home);
    let mut found = Vec::new();
    for path in edits.changed_files() {
        let number = path.file_name().and_then(|name| name.to_str()).and_then(|name| name.get(..4)?.parse().ok());
        let (Some(number), true) = (number, path.parent() == Some(decisions.as_path())) else { continue };
        let id = adr_id(number);
        let (Some(before), Some(after)) = (recorded_text(ctx, &path)?, edits.read_text(&path)?) else { continue };
        let before = front_of(&id, &before)?;
        if changes_mission(&before, &front_of(&id, &after)?) {
            found.push(format!("{id} \"{}\"", field(&before, "title")));
        }
    }
    Ok(found)
}

fn index_path(ctx: &Ctx) -> PathBuf {
    decisions_dir(&ctx.home).join("README.md")
}

fn read_index(ctx: &Ctx, edits: &mut Edits) -> Result<String, PmError> {
    let path = index_path(ctx);
    edits.read_text(&path)?.ok_or_else(|| EngineError::new("OS 오류", format!("README({}) 부재 — 바뀐 것 없음", display(&path))).into())
}

/// 첫 제목줄 다음에 처음 나오는 인용 줄(`> `)의 글. 요약이다. 없으면 빈 글이다.
fn summary_of(text: &str) -> &str {
    let body = split_front(text).1.lines().skip_while(|line| !line.starts_with("# ")).skip(1).find(|line| !line.trim().is_empty());
    body.and_then(|line| line.strip_prefix("> ")).unwrap_or_default().trim()
}

/// 물린 기록을 되살리는 명령.
fn restore(ctx: &Ctx, id: &str) -> Result<String, PmError> {
    let head = format!("adr discard {id} ");
    let found = recent(ctx, LOOK_BACK)?.into_iter().find(|fix| fix.subject.starts_with(&head));
    Ok(found.map_or("pm undo".to_string(), |fix| format!("pm undo {}", short(fix.commit()))))
}

// ── 고치기 ──────────────────────────────────────────────────────────────────

pub fn plan_adr_edit(ctx: &Ctx, number: u64, edit: &AdrEdit, edits: &mut Edits) -> Result<Fix, PmError> {
    let record = take(ctx, number, edits)?;
    let id = record.id.as_str();
    let status = field(&record.front, "status");
    if edit.changes_standing() && status == DEPRECATED {
        return Err(stopped(format!("{id} 는 물린 기록이다. 되살리기: `{}`", restore(ctx, id)?)));
    }
    let old_index = read_index(ctx, edits)?;
    let (mut text, mut index, mut fix) = (record.text.clone(), old_index.clone(), Fix::default());
    if let Some((old, new)) = &edit.text {
        text = change_body(&record, &status, old, new, &mut fix)?;
    }
    if let Some(title) = &edit.title {
        text = set_field(&text, "title", Some(&yaml_value(&Value::Str(title.clone()))));
        let (front, body) = split_front(&text);
        let body_after = retitled(body, id, title);
        if !body_after.contains(&format!("# {id} — {title}\n")) {
            fix.notes.push(format!("본문의 첫 제목줄이 `# {id} — ` 꼴이 아니라 그대로 두었다"));
        }
        text = format!("{front}{body_after}");
        index = update_row(&index, number, Some(title), None);
    }
    if let Some(wanted) = &edit.status {
        if let Some(by) = [LifecycleVerb::Supersedes, LifecycleVerb::Amends].into_iter().find(|verb| !front_list(&text, verb.back_field()).is_empty()) {
            return Err(stopped(format!("{id} 의 상태는 관계가 정한다.\n{}", relations_to_drop(number, by, &front_list(&text, by.back_field())))));
        }
        text = set_field(&text, "status", Some(wanted));
    }
    let (old_summary, summary) = (summary_of(&record.text).to_string(), summary_of(&text).to_string());
    if old_summary != summary {
        if let Some(problem) = summary_problem(&summary) {
            return Err(stopped(format!("첫 제목줄 아래의 요약이 바뀌었다. {}", problem.split(". `").next().unwrap_or_default())));
        }
        for target in front_list(&text, "amends").iter().chain(&front_list(&text, "supersedes")).filter_map(|target| parse_adr_num(target).ok()) {
            index = update_summary(&index, target, &old_summary, &summary);
        }
    }
    let gone = change_relations(ctx, number, edit, &summary, edits, &mut text, &mut index, &mut fix)?;
    if edit.related.is_some() || edit.amends.is_some() || edit.supersedes.is_some() || edit.refines.is_some() {
        text = change_related(ctx, edit, &text, &gone)?;
    }
    if let Some(change) = &edit.tags {
        let tags = change.apply(&list_field(&record.front, "tags"));
        text = set_field(&text, "tags", Some(&flow_list(&tags)));
        index = update_row(&index, number, None, Some(&tags));
    }
    let lines = changed_lines(&record.front, &front_of(id, &text)?);
    fix.changes.extend(lines.into_iter().map(|line| (id.to_string(), line)));
    if fix.changes.is_empty() {
        return Ok(Fix::default());
    }
    text = set_front(&text, "updated", Some(&today_local(ctx.clock)?), &["created"]);
    edits.write_text(&record.path, &text)?;
    if index != old_index {
        edits.write_text(&index_path(ctx), &index)?;
        if edit.title.is_some() || edit.tags.is_some() || old_summary != summary {
            fix.also.push(format!("색인의 {id} 줄"));
        }
    } else if edit.title.as_ref().is_some_and(|title| *title != field(&record.front, "title")) {
        fix.notes.push(format!("색인에 {id} 의 줄이 없어 제목을 그곳에는 적지 못했다: {}", rel_to_repo(&ctx.home, &index_path(ctx))));
    }
    Ok(fix)
}

fn set_field(text: &str, key: &str, value: Option<&str>) -> String {
    let at = FIELDS.iter().position(|known| *known == key).unwrap_or(0);
    let after: Vec<&str> = FIELDS[..at].iter().rev().copied().collect();
    set_front(text, key, value, &after)
}

/// `number` 를 바꾸고 있는 기록들과 그 관계를 빼는 명령.
fn relations_to_drop(number: u64, verb: LifecycleVerb, by: &[String]) -> String {
    let said = |id: &String| match parse_adr_num(id) {
        Ok(other) => format!("{id} 가 바꾸고 있다. 관계를 뺀다: `pm adr edit {other:04} --{} -{number:04}`", verb.name()),
        Err(_) => format!("{id} 가 바꾼 것으로 적혀 있다. 결정 기록이 아니라 머리말의 `{}` 를 고치고 `pm session submit '<제목>'` 으로 올린다", verb.back_field()),
    };
    by.iter().map(said).collect::<Vec<_>>().join("\n")
}

/// 본문의 글 하나를 바꾼 전체 글.
fn change_body(record: &Record, status: &str, old: &str, new: &str, fix: &mut Fix) -> Result<String, PmError> {
    let id = &record.id;
    let (front, body) = split_front(&record.text);
    let above = front.matches('\n').count();
    let changed = replace_once(body, old, new).map_err(|places| match places.len() {
        0 if front.contains(old) => stopped(format!("그 글은 {id} 의 머리말에 있다. 머리말은 `--title`, `--status`, `--tags` 같은 옵션으로 고친다")),
        0 => stopped(format!("그 글이 {id} 의 본문에 없다. 파일의 글을 그대로 옮겨 적는다: {}", record.path.file_name().unwrap_or_default().to_string_lossy())),
        count => {
            let line = |at: &usize| format!("\n  {}행: {}", above + at, brief(body.lines().nth(at - 1).unwrap_or_default()));
            let more = if count > SHOWN_PLACES { format!("\n  외 {}곳", count - SHOWN_PLACES) } else { String::new() };
            stopped(format!("그 글이 {id} 의 {count}곳에 있다. 앞뒤의 글을 더 적어 하나만 가리키게 한다.{}{more}", places.iter().take(SHOWN_PLACES).map(line).collect::<String>()))
        }
    })?;
    let at = body.find(old).expect("한 곳에 있다");
    let heading = body.split_inclusive('\n').scan(0, |from, line| {
        *from += line.len();
        Some((*from - line.len(), line))
    });
    if heading.into_iter().find(|(_, line)| line.starts_with(&format!("# {id} "))).is_some_and(|(from, line)| at < from + line.trim_end().len() && from < at + old.len()) {
        return Err(stopped(format!("그 글은 {id} 의 제목줄에 있다. 제목 고치기: `pm adr edit {id} --title '<제목>'`")));
    }
    let blank = adr_blank_sections(body);
    let emptied: Vec<String> = adr_blank_sections(&changed).into_iter().filter(|name| !blank.contains(name)).collect();
    if !emptied.is_empty() {
        return Err(stopped(format!("{} 절이 비게 된다. 그 절에 남길 글을 새 글에 적는다", emptied.join(", "))));
    }
    if old != new {
        let new = if new.trim().is_empty() { "(지움)".to_string() } else { brief(new) };
        fix.changes.push((id.clone(), format!("글: {} → {new} ({}행)", brief(old), above + body[..at].matches('\n').count() + 1)));
    }
    let decision = |text: &str| -> Vec<String> { split_sections(text).1.into_iter().filter(|(heading, _)| DECISION.contains(&section_name(heading))).map(|(_, body)| body).collect() };
    if decision(body) != decision(&changed) && status != "proposed" {
        let number = id.trim_start_matches("ADR-");
        fix.notes.push(format!(
            "결정의 글이 바뀌었다. 읽는 사람이 앞으로 다르게 하게 되면 되돌리고 새 기록으로 낸다: `pm adr new --amends {number} --title '<제목>' --slug <영문 이름> --summary '<한 줄>'`. 통째로 바뀌면 `--amends` 대신 `--supersedes` 다"
        ));
    }
    Ok(format!("{front}{changed}"))
}

/// 세 관계를 바꾸고, 대상의 상태와 색인을 맞춘다. 더는 관계가 없는 대상들을 준다.
#[allow(clippy::too_many_arguments)]
fn change_relations(ctx: &Ctx, number: u64, edit: &AdrEdit, summary: &str, edits: &mut Edits, text: &mut String, index: &mut String, fix: &mut Fix) -> Result<Vec<String>, PmError> {
    let id = adr_id(number);
    let relations = [("amends", Some(LifecycleVerb::Amends), &edit.amends), ("supersedes", Some(LifecycleVerb::Supersedes), &edit.supersedes), ("refines", None, &edit.refines)];
    let (mut dropped, mut added) = (Vec::new(), Vec::new());
    for (key, verb, change) in relations {
        let Some(change) = change else { continue };
        let now = front_list(text, key);
        let new = change.apply(&now);
        let only = |one: &[String], other: &[String]| -> Vec<String> { one.iter().filter(|target| !other.contains(target)).cloned().collect() };
        for target in only(&new, &now) {
            if target == id {
                return Err(stopped(format!("{id} 가 자기 자신을 가리킬 수 없다: `--{key}`")));
            }
            take(ctx, parse_adr_num(&target).map_err(stopped)?, edits)?;
            added.extend(verb.map(|verb| (verb, target)));
        }
        dropped.extend(only(&now, &new).into_iter().map(|target| (verb, target)));
        *text = set_field(text, key, (!new.is_empty()).then(|| flow_list(&new)).as_deref());
    }
    let changes = dropped.iter().filter_map(|(verb, target)| Some((false, (*verb)?, target))).chain(added.iter().map(|(verb, target)| (true, *verb, target)));
    let mut moved = Vec::new();
    for (add, verb, target) in changes {
        relate(ctx, target, &Relation { verb, add, id: &id, summary }, edits, index, fix, &mut moved)?;
    }
    fix.also.extend(moved.into_iter().map(status_line));
    if !added.is_empty() {
        let (numbers, ids): (Vec<u64>, Vec<String>) = added.iter().filter_map(|(_, target)| Some((parse_adr_num(target).ok()?, target.clone()))).unzip();
        fix.notes.push(format_advisory(&id, &ids, &other_documents(ctx, number, &numbers)?));
    }
    Ok(dropped.into_iter().map(|(_, target)| target).collect())
}

/// 관계 하나를 대상의 글과 색인에 적는다. 없어진 대상을 빼는 것이면 할 일이 없다.
/// `moved` 에 대상마다의 처음 상태와 끝 상태를 적는다.
fn relate(ctx: &Ctx, target: &str, relation: &Relation, edits: &mut Edits, index: &mut String, fix: &mut Fix, moved: &mut Vec<(String, String, String)>) -> Result<(), PmError> {
    let Ok(number) = parse_adr_num(target) else { return Ok(()) };
    let Some(path) = find_target_file(&decisions_dir(&ctx.home), number)? else { return Ok(()) };
    let record = take(ctx, number, edits)?;
    let (changed, new_index, note) = change_relation(&record.text, index, number, relation).map_err(readme_rule)?;
    *index = new_index;
    fix.notes.extend(note);
    let status = |front: &Value| field(front, "status");
    let after = status(&front_of(target, &changed)?);
    match moved.iter_mut().find(|(known, ..)| known == target) {
        Some((.., now)) => *now = after,
        None => moved.push((target.to_string(), status(&record.front), after)),
    }
    edits.write_text(&path, &changed)
}

fn status_line((target, before, after): (String, String, String)) -> String {
    if before == after { format!("{target} 상태: {after} 그대로") } else { format!("{target} 상태: {before} → {after}") }
}

/// `related` 는 관계의 대상이 앞이고 겹치지 않는다. 관계에서 뺀 것은 여기서도 빠진다.
fn change_related(ctx: &Ctx, edit: &AdrEdit, text: &str, gone: &[String]) -> Result<String, PmError> {
    let now = front_list(text, "related");
    let kept: Vec<String> = now.iter().filter(|item| !gone.contains(item)).cloned().collect();
    let wanted = edit.related.as_ref().map_or(kept.clone(), |change| change.apply(&kept));
    for item in wanted.iter().filter(|item| !now.contains(item)) {
        if let Some(problem) = spike_problem(&ctx.home, item, false)? {
            return Err(stopped(problem));
        }
    }
    let mut related: Vec<String> = Vec::new();
    for item in ["amends", "supersedes", "refines"].iter().flat_map(|key| front_list(text, key)).chain(wanted) {
        if !related.contains(&item) {
            related.push(item);
        }
    }
    Ok(if related == now { text.to_string() } else { set_field(text, "related", Some(&flow_list(&related))) })
}

/// 그 결정들을 적은 문서. 이 기록과 색인은 뺀다.
fn other_documents(ctx: &Ctx, number: u64, targets: &[u64]) -> Result<Vec<ScopeHit>, PmError> {
    let own = [find_target_file(&decisions_dir(&ctx.home), number)?, Some(index_path(ctx))];
    let mut files = default_scope_files(&ctx.home)?;
    files.retain(|path| !own.iter().flatten().any(|own| own == path));
    Ok(collect_reference_scope(&ctx.home.root, targets, &files)?)
}

// ── 물리기 ──────────────────────────────────────────────────────────────────

pub fn plan_adr_discard(ctx: &Ctx, number: u64, reason: &str, edits: &mut Edits) -> Result<Fix, PmError> {
    let record = take(ctx, number, edits)?;
    let id = record.id.as_str();
    if field(&record.front, "status") == DEPRECATED {
        return Err(stopped(format!("{id} 는 이미 물린 기록이다. 되살리기: `{}`", restore(ctx, id)?)));
    }
    let used: Vec<String> = [LifecycleVerb::Supersedes, LifecycleVerb::Amends]
        .into_iter()
        .map(|verb| (verb, front_list(&record.text, verb.back_field()).into_iter().filter(|by| parse_adr_num(by).is_ok()).collect::<Vec<_>>()))
        .filter(|(_, by)| !by.is_empty())
        .map(|(verb, by)| relations_to_drop(number, verb, &by))
        .collect();
    if !used.is_empty() {
        return Err(stopped(format!("{id} 를 다른 기록이 바꾸고 있어 물릴 수 없다.\n{}", used.join("\n"))));
    }
    let (reason, date) = (reason.split_whitespace().collect::<Vec<_>>().join(" "), today_local(ctx.clock)?);
    let title = field(&record.front, "title");
    let mut fix = Fix { changes: vec![(id.to_string(), format!("물림: {reason}"))], subject: format!("{id} {title} ({reason})"), ..Fix::default() };
    let mut index = read_index(ctx, edits)?;
    let mut moved = Vec::new();
    for verb in [LifecycleVerb::Amends, LifecycleVerb::Supersedes] {
        for target in front_list(&record.text, verb.name()) {
            relate(ctx, &target, &Relation { verb, add: false, id, summary: summary_of(&record.text) }, edits, &mut index, &mut fix, &mut moved)?;
        }
    }
    fix.also.extend(moved.into_iter().map(status_line));
    let text = ["amends", "supersedes"].iter().fold(record.text.clone(), |text, key| set_field(&text, key, None));
    let text = set_front(&set_field(&text, "status", Some(DEPRECATED)), "updated", Some(&date), &["created"]);
    let (front, body) = split_front(&text);
    let mark = format!("> 물림 ({date}): {reason}\n");
    let heading = body.split_inclusive('\n').scan(0, |end, line| {
        *end += line.len();
        Some((*end, line))
    });
    let body = match heading.into_iter().find(|(_, line)| line.starts_with("# ")) {
        Some((end, _)) => format!("{}\n{mark}{}", &body[..end], &body[end..]),
        None => format!("\n{mark}{body}"),
    };
    edits.write_text(&record.path, &format!("{front}{body}"))?;
    edits.write_text(&index_path(ctx), &drop_row(&index, number))?;
    fix.also.push("색인에서 뺀다. 파일과 번호는 남는다".to_string());
    let log = log_file(&ctx.home);
    append_entry(edits, &log, &build_log_entry("decide", None, &format!("[[{id}]] 물림 — {title}"), &reason, &date))?;
    fix.also.push("log 에 한 항목을 더한다".to_string());
    let root = &ctx.home.root;
    let mention = |hit: ScopeHit| -> Result<Mention, PmError> { Ok(Mention { ticket: ticket_of(ctx, &root.join(&hit.path))?, path: hit.path, line: 0, text: String::new(), count: hit.matched_ids.len() }) };
    let mentions: Vec<Mention> = other_documents(ctx, number, &[number])?.into_iter().map(mention).collect::<Result<_, _>>()?;
    if !mentions.is_empty() {
        fix.also.push(format!("적은 곳: {} (그대로 둔다)", counted(ctx, &mentions)));
    }
    Ok(fix)
}
