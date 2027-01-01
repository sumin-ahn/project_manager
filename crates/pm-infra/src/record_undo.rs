//! 고치는 명령이 한 커밋을 되돌린다. 저장해 둔 것은 없고 git 이력의 앞뒤 글만 본다.
//!
//! 커밋이 바꾼 칸과 줄만 지금 글에서 거꾸로 하므로 그 뒤에 잡혔거나 본문을 고쳤어도 된다. 같은 곳이 또 바뀌었으면 `Fix::blocked` 에 적는다.

use crate::adr_fix::recorded_text;
use crate::board_git;
use crate::cluster_store::BRANCH_KEY;
use crate::ctx::Ctx;
use crate::paths::{decisions_dir, rel_to_repo};
use crate::prefix_registry::{prefix_scan, ScannedTicket};
use crate::record_push::{commit_changes, commit_moves, git_at, pair_line, Edits, FileChange, Git, Place, PAIR_HEAD};
use crate::rename::{held_by_others, records_now, Change, Decided, Renumber, PREFIX_HEAD};
use crate::session_store::{caller, sessions_in_env};
use crate::ticket_fix::{changed_lines, cluster_problem, depend_problem, may_fix, ticket_name_at, waits_on, Act, Fix};
use crate::ticket_links::{field, list_field, waiting_for};
use crate::ticket_store::{clusters_dir, find_ticket_for_mutation, issued_id_from, ticket_now, FindTicketError};
use pm_core::adr_rules::changes_mission;
use pm_core::exit::{EngineError, PmError};
use pm_core::fix_rules::{renumbered, split_front, undo_front, undo_lines, undoable};
use pm_core::prefix_rules::NO_PREFIX_LABEL;
use pm_core::ticket_rules::{parse_ticket_text, ticket_id_in_name, ticket_prefix, TERMINAL_STATUS_DIRS};
use pm_pycompat::pyyaml::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// 되돌릴 고침 하나. 두 저장소에 걸쳤으면 `home` 이 PM 홈의 짝 커밋이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FixCommit {
    pub board: Option<String>,
    pub home: Option<String>,
    pub subject: String,
    pub at: String,
    /// 번호를 바꾼 커밋이 함께 바꾼 프리픽스의 (옛것, 새것). 어느 칸이었는지 몰라 되돌리지 못하면 새것이 None 이다.
    pub prefixes: Vec<(String, Option<String>)>,
}

impl FixCommit {
    /// 되돌리는 명령에 적는 커밋.
    pub fn commit(&self) -> &str {
        self.board.as_deref().or(self.home.as_deref()).expect("둘 가운데 하나는 있다")
    }

    /// 번호를 바꾼 것인가. 그러면 `numbers_back` 이 되돌린다.
    pub fn is_renumbering(&self) -> bool {
        renumbered(&self.subject)
    }
}

/// 커밋 하나의 글.
struct Commit {
    sha: String,
    seconds: i64,
    at: String,
    parents: usize,
    subject: String,
    /// 짝인 board 의 커밋. PM 홈의 커밋에만 있다.
    pair: Option<String>,
    prefixes: Vec<(String, Option<String>)>,
}

const FORMAT: &str = "--format=%H%x1f%ct%x1f%cd%x1f%P%x1f%s%x1f%b%x1e";
const DATE: &str = "--date=format-local:%Y-%m-%d %H:%M";
/// `undoable` 이 받는 제목을 git 이 먼저 고른다.
const FIXES: &str = "^(edit|discard|reopen|undo|adr edit|adr discard|log edit|log discard) |^이름 바꾸기 T-";

fn read_log(text: &str) -> Vec<Commit> {
    let read = |entry: &str| {
        let fields: Vec<&str> = entry.trim_start_matches(['\n', '\r']).split('\u{1f}').collect();
        let [sha, seconds, at, parents, subject, body] = fields.as_slice() else { return None };
        Some(Commit {
            sha: sha.to_string(),
            seconds: seconds.parse().ok()?,
            at: at.to_string(),
            parents: parents.split_whitespace().count(),
            subject: subject.to_string(),
            pair: body.lines().find_map(|line| line.strip_prefix(PAIR_HEAD)).map(|sha| sha.trim().to_string()),
            prefixes: body.lines().filter_map(|line| line.trim_end().strip_prefix(PREFIX_HEAD)).map(|line| line.split_once('=').map_or((line.to_string(), None), |(old, new)| (old.to_string(), Some(new.to_string())))).collect(),
        })
    };
    text.split('\u{1e}').filter_map(read).collect()
}

/// 기록을 두는 저장소들. board 를 떼지 않은 홈은 하나다.
fn places(ctx: &Ctx) -> Result<Vec<Place>, PmError> {
    Ok(if board_git::enabled(&ctx.home, ctx.env)? { vec![Place::Board, Place::Home] } else { vec![Place::Board] })
}

/// 최근의 고침을 새것부터 `count` 개.
pub fn recent(ctx: &Ctx, count: usize) -> Result<Vec<FixCommit>, PmError> {
    let most = format!("-{count}");
    let mut found = Vec::new();
    for place in places(ctx)? {
        let root = git_at(ctx, place)?;
        let git = Git { runner: ctx.git, root: &root };
        if git.rev("HEAD")?.is_none() {
            continue;
        }
        // 짝이 있는 PM 홈의 커밋은 board 의 것이 대신한다.
        let commits = read_log(&git.text(None, &["log", &most, "-E", &format!("--grep={FIXES}"), FORMAT, DATE])?);
        found.extend(commits.into_iter().filter(|commit| commit.pair.is_none() && undoable(&commit.subject).is_ok()).map(|commit| (commit.seconds, place, commit)));
    }
    found.sort_by_key(|(seconds, ..)| std::cmp::Reverse(*seconds));
    let of = |place: Place, wanted: Place, sha: &str| (place == wanted).then(|| sha.to_string());
    Ok(found
        .into_iter()
        .take(count)
        .map(|(_, place, commit)| FixCommit { board: of(place, Place::Board, &commit.sha), home: of(place, Place::Home, &commit.sha), subject: commit.subject, at: commit.at, prefixes: commit.prefixes })
        .collect())
}

/// 그 번호의 고침. 안쪽 `Err` 는 되돌릴 수 없는 까닭과 대신 할 것이다.
pub fn find(ctx: &Ctx, given: &str) -> Result<Result<FixCommit, String>, PmError> {
    if given.len() < 4 || !given.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Ok(Err(format!("{given} 는 커밋 번호가 아니다. 고친 명령의 끝 줄이나 `pm undo` 에 나온 것을 적는다")));
    }
    let places = places(ctx)?;
    for place in &places {
        let root = git_at(ctx, *place)?;
        let git = Git { runner: ctx.git, root: &root };
        let resolved = git.run(None, &["rev-parse", "-q", "--verify", &format!("{given}^{{commit}}")])?;
        let sha = resolved.stdout.trim().to_string();
        // 올리지 못해 버린 커밋은 객체만 남아 있다.
        if resolved.code != 0 || git.rev("HEAD")?.is_none() || !git.contains("HEAD", &sha)? {
            continue;
        }
        let Some(commit) = read_log(&git.text(None, &["log", "-1", FORMAT, DATE, &sha])?).pop() else { continue };
        if let Err(instead) = undoable(&commit.subject) {
            // 티켓 없이 프리픽스의 칸만 바꾼 커밋은 본문에 그 줄이 있다.
            let cells: Vec<String> = commit.prefixes.iter().map(|(old, new)| cells_again(old, new.as_deref())).collect();
            let instead = if cells.is_empty() { instead.to_string() } else { cells.join("\n") };
            return Ok(Err(format!("{} 은 되돌리지 않는다: {}\n{instead}", short(&sha), commit.subject)));
        }
        if commit.parents != 1 {
            return Ok(Err(format!("{} 은 합친 커밋이라 되돌리지 않는다: {}", short(&sha), commit.subject)));
        }
        let (board, home) = match place {
            Place::Board if places.len() > 1 => {
                let root = git_at(ctx, Place::Home)?;
                let git = Git { runner: ctx.git, root: &root };
                let paired = match git.rev("HEAD")? {
                    Some(_) => git.text(None, &["log", "-1", "-F", &format!("--grep={}", pair_line(&sha)), "--format=%H"])?,
                    None => String::new(),
                };
                (Some(sha), Some(paired).filter(|paired| !paired.is_empty()))
            }
            Place::Board => (Some(sha), None),
            Place::Home => (commit.pair, Some(sha)),
        };
        return Ok(Ok(FixCommit { board, home, subject: commit.subject, at: commit.at, prefixes: commit.prefixes }));
    }
    Ok(Err(format!("커밋 {given} 이 이 기록에 없거나 번호가 짧아 하나로 정해지지 않는다. 되돌릴 수 있는 것은 `pm undo` 로 본다")))
}

/// 비운 기본 프리픽스를 다시 정하는 명령. `ack` 는 그 프리픽스를 쓰는 티켓이 없을 때 붙일 확인이다.
fn default_again(prefix: &str, ack: &str) -> String {
    format!("다시 정하려면: task 는 `pm config task prefix <task> {prefix}{ack}`, 저장소는 `pm board init --repo <저장소> --prefix {prefix}{ack}`")
}

fn cells_again(old: &str, new: Option<&str>) -> String {
    let ack = format!(" --user-ack {old}");
    match new {
        Some(new) => format!("사용자가 {old} 로 돌리라고 하면: `pm board prefix rename {new} {old}{ack}`"),
        None => format!("사용자가 {old} 를 다시 쓰라고 하면 {}", default_again(old, &ack)),
    }
}

pub fn short(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

// ── 거꾸로 하기 ─────────────────────────────────────────────────────────────

fn plain(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// 지금 글에서 커밋이 바꾼 것만 거꾸로 한 글. `Err` 는 또 바뀐 자리들이다.
fn undone(now: &str, before: &str, after: &str) -> Result<String, Vec<String>> {
    if now == after {
        return Ok(before.to_string());
    }
    if now == before {
        return Ok(now.to_string());
    }
    let ((now_front, now_body), (before_front, before_body), (after_front, after_body)) = (split_front(now), split_front(before), split_front(after));
    // 칸이 또 바뀌었으면 그 칸을 따라 바뀐 본문의 줄은 말하지 않는다.
    Ok(undo_front(now_front, before_front, after_front)? + &undo_lines(now_body, before_body, after_body)?)
}

/// 커밋이 바꾼 티켓 하나의 앞뒤 (경로, 글).
#[derive(Default)]
struct TicketChange {
    before: Option<(PathBuf, String)>,
    after: Option<(PathBuf, String)>,
}

fn front(text: &str) -> Value {
    parse_ticket_text(text, "").map_or_else(|_| Value::Map(Vec::new()), |(front, _)| front)
}

/// 커밋이 바꾼 것을 거꾸로 한 계획. 티켓은 번호로 찾으므로 상태 폴더와 파일 이름이 바뀌었어도 된다. 티켓이 아닌 파일은 경로로 찾는다.
pub fn plan_undo(ctx: &Ctx, place: Place, commit: &str, edits: &mut Edits) -> Result<Fix, PmError> {
    let mut fix = Fix::default();
    let mut tickets: BTreeMap<String, TicketChange> = BTreeMap::new();
    let mut files: Vec<FileChange> = Vec::new();
    for change in commit_changes(ctx, place, commit)? {
        // 이름만으로는 번호가 갈릴 수 있어 커밋의 글에 적힌 것을 쓴다.
        let given = [&change.after, &change.before].into_iter().flatten().map(|text| front(&plain(text))).find(|front| front.get("id").is_some());
        let id = if ticket_name_at(ctx, &change.path).is_some() { issued_id_from(&change.path, given.as_ref())? } else { None };
        let Some(id) = id else {
            files.push(change);
            continue;
        };
        let ticket = tickets.entry(id).or_default();
        if let Some(text) = change.before {
            ticket.before = Some((change.path.clone(), plain(&text)));
        }
        if let Some(text) = change.after {
            ticket.after = Some((change.path, plain(&text)));
        }
    }
    let together: Vec<String> = tickets.keys().cloned().collect();
    for (id, change) in &tickets {
        undo_ticket(ctx, id, change, &together, edits, &mut fix)?;
    }
    let beside = !tickets.is_empty();
    // 티켓을 되돌릴 수 없으면 그것을 따라 바뀐 파일은 볼 것이 없다.
    for change in files.into_iter().filter(|_| fix.blocked.is_empty()).collect::<Vec<_>>() {
        undo_file(ctx, change, commit, beside, edits, &mut fix)?;
    }
    Ok(fix)
}

/// `together` 는 그 커밋이 함께 바꾼 티켓들이다. 서로의 선행과 상태는 함께 돌아간다.
fn undo_ticket(ctx: &Ctx, id: &str, change: &TicketChange, together: &[String], edits: &mut Edits, fix: &mut Fix) -> Result<(), PmError> {
    let mut block = |why: String| fix.blocked.push((id.to_string(), why));
    let (Some((before_path, before)), Some((after_path, after))) = (&change.before, &change.after) else {
        block("이 커밋이 만들거나 지운 티켓이라 되돌리지 않는다".to_string());
        return Ok(());
    };
    let (status, path) = match find_ticket_for_mutation(&ctx.home, id) {
        Ok(found) => found,
        Err(FindTicketError::NotFound(_)) => {
            block(match ticket_now(&ctx.home, ctx.out, id)? {
                Some(now) => format!("번호가 {now} 로 바뀌었다. 지금 번호로 고친다: `pm board edit {now} …`"),
                None => "티켓이 없다".to_string(),
            });
            return Ok(());
        }
        Err(FindTicketError::Duplicate(why)) => {
            block(why.strip_prefix("멈춤: ").unwrap_or(&why).to_string());
            return Ok(());
        }
        Err(FindTicketError::Engine(error)) => return Err(error.into()),
    };
    let now = edits.read_text(&path)?.unwrap_or_default();
    let new = match undone(&now, before, after) {
        Ok(new) => new,
        Err(problems) => {
            problems.into_iter().for_each(&mut block);
            return Ok(());
        }
    };
    let (now_front, new_front) = (front(&now), front(&new));
    let folder = |path: &Path| path.parent().and_then(Path::file_name).map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    // 커밋이 상태나 이름을 바꿨고 지금도 그대로면 앞의 자리로 돌린다.
    let to = if folder(before_path) != folder(after_path) && status == folder(after_path) { before_path.parent() } else { path.parent() };
    let name = if before_path.file_name() != after_path.file_name() && path.file_name() == after_path.file_name() { before_path.file_name() } else { path.file_name() };
    let to = to.zip(name).map(|(folder, name)| folder.join(name)).expect("티켓은 상태 폴더 안에 있다");
    if new == now && to == path {
        return Ok(());
    }
    // 고칠 때와 같은 조건을 지킨다. 남이 잡았거나 일하는 중인 티켓의 자리를 바꾸지 않는다.
    let differs = |key: &str| now_front.get(key) != new_front.get(key);
    let act = if !differs("status") && (differs("created_by") || differs("cluster")) {
        Act::Move
    } else if !TERMINAL_STATUS_DIRS.contains(&status.as_str()) && TERMINAL_STATUS_DIRS.contains(&field(&new_front, "status").as_str()) {
        Act::Discard
    } else {
        Act::Fields
    };
    let (records, caller) = (records_now(ctx)?, caller(&ctx.home, ctx.env)?);
    let mut why = may_fix(ctx, &records, caller.as_ref(), id, &status, &now_front, act)?;
    // 끝난 티켓이 다시 열리면 선행과 묶음을 새로 더하는 것과 같다. 끝난 채로 두는 티켓의 선행은 아무도 기다리지 않는다.
    let ends = TERMINAL_STATUS_DIRS.contains(&field(&new_front, "status").as_str());
    let opens = TERMINAL_STATUS_DIRS.contains(&status.as_str()) && !ends;
    if why.is_none() && (act == Act::Move || opens) {
        let with = if opens { format!(". 묶음에서 빼고 열려면: `pm board reopen {id} --reason '<까닭>'`, `pm board edit {id} --cluster none`") } else { String::new() };
        why = cluster_problem(ctx, &records, caller.as_ref(), &field(&new_front, "cluster"))?.map(|why| why + &with);
    }
    if why.is_none() {
        let (now, new) = (list_field(&now_front, "depends_on"), list_field(&new_front, "depends_on"));
        let with = if opens { format!(". 그것을 빼고 열려면: `pm board reopen {id} --reason '<까닭>'`") } else { String::new() };
        why = waiting_problem(ctx, id, act, if opens { &[] } else { &now }, if ends { &[] } else { &new }, together)?.map(|why| why + &with);
    }
    if let Some(why) = why {
        block(why);
        return Ok(());
    }
    let lines = changed_lines(&now_front, &new_front);
    let lines = if lines.is_empty() { vec!["본문을 앞의 글로".to_string()] } else { lines };
    fix.changes.extend(lines.into_iter().map(|line| (id.to_string(), line)));
    if to == path {
        return edits.write_text(&path, &new);
    }
    if edits.read(&to)?.is_some() {
        fix.blocked.push((id.to_string(), format!("돌아갈 자리에 다른 파일이 있다: {}", rel_to_repo(&ctx.home, &to))));
        return Ok(());
    }
    if to.file_name() != path.file_name() {
        fix.also.push(format!("파일 이름: {} → {}", shown_name(&path), shown_name(&to)));
    }
    edits.write_text_like(&path, &to, &new)?;
    edits.remove(&path)
}

/// 되돌리면 기다림이 깨지는 까닭. 그 뒤에 버린 티켓을 다시 기다리거나, 돌고 돌거나, 다시 버리는 티켓을 기다리는 다른 티켓이 생긴 것이다.
fn waiting_problem(ctx: &Ctx, id: &str, act: Act, now: &[String], new: &[String], together: &[String]) -> Result<Option<String>, PmError> {
    for dep in new.iter().filter(|dep| !now.contains(dep) && !together.contains(dep)) {
        if let Some(why) = depend_problem(ctx, Some(id), dep)? {
            return Ok(Some(why));
        }
        if waits_on(ctx, dep, id)? {
            return Ok(Some(format!("먼저 끝낼 티켓이 돌고 돈다: {id} → {dep} → {id}")));
        }
    }
    if act == Act::Discard {
        let waiting: Vec<String> = waiting_for(ctx, &[id.to_string()])?.into_iter().map(|(_, _, fm)| field(&fm, "id")).filter(|waiting| !together.contains(waiting)).collect();
        if !waiting.is_empty() {
            return Ok(Some(format!("{} 가 이 티켓을 기다린다. 그것까지 고치며 버린다: `pm board discard {id} --reason '<까닭>'`", waiting.join(", "))));
        }
    }
    Ok(None)
}

fn shown_name(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

/// 티켓이 아닌 파일. `beside` 면 티켓과 함께 바뀐 것이라 결과의 뒤에 적는다.
fn undo_file(ctx: &Ctx, change: FileChange, commit: &str, beside: bool, edits: &mut Edits, fix: &mut Fix) -> Result<(), PmError> {
    let record = change.path.starts_with(clusters_dir(&ctx.home));
    let label = if record { change.path.file_stem().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default() } else { rel_to_repo(&ctx.home, &change.path).replace('\\', "/") };
    let (before, after) = (change.before.as_deref().map(plain), change.after.as_deref().map(plain));
    let now = edits.read_text(&change.path)?;
    let mut lines = Vec::new();
    match (now, before, after) {
        (now, before, _) if now == before => return Ok(()),
        // 커밋이 만든 파일은 그대로일 때만 지우고, 지운 파일은 그 자리가 비었을 때만 되살린다.
        (Some(now), None, Some(after)) if now == after => {
            edits.remove(&change.path)?;
            if !record {
                lines.push("지움".to_string());
            }
        }
        (None, Some(before), None) => {
            if record {
                let branch = field(&front(&before), BRANCH_KEY);
                lines.push(format!("묶음을 되살림{}", if branch.is_empty() { String::new() } else { format!(" (브랜치 {branch})") }));
            } else {
                lines.push("되살림".to_string());
            }
            edits.write_text(&change.path, &before)?;
        }
        (Some(now), Some(before), Some(after)) => match undone(&now, &before, &after) {
            Ok(new) => {
                lines = changed_lines(&front(&now), &front(&new));
                if lines.is_empty() && new != now {
                    lines.push("글을 앞의 것으로".to_string());
                }
                if new != now {
                    edits.write_text(&change.path, &new)?;
                }
                let recorded = || Ok::<_, PmError>(recorded_text(ctx, &change.path)?.is_some_and(|recorded| changes_mission(&front(&recorded), &front(&new))));
                if change.path.starts_with(decisions_dir(&ctx.home)) && !sessions_in_env(ctx.env)?.is_empty() && recorded()? {
                    fix.blocked.push((label.clone(), format!("미션 범위의 결정이라 상태와 관계는 세션이 되돌리지 않는다. 사용자가 터미널에서 부른다: `pm undo {}`", short(commit))));
                }
            }
            Err(problems) => fix.blocked.extend(problems.into_iter().map(|why| (label.clone(), why))),
        },
        (_, _, _) => fix.blocked.push((label.clone(), "그 뒤에 만들었거나 지웠거나 바꾼 파일이다".to_string())),
    }
    if beside {
        fix.also.extend(lines.into_iter().map(|line| format!("{label} {line}")));
    } else {
        fix.changes.extend(lines.into_iter().map(|line| (label.clone(), line)));
    }
    Ok(())
}

/// 티켓 파일의 (번호, 이름에서 번호를 뺀 나머지). 이름만으로는 번호가 갈릴 수 있어 쓰거나 쓰던 번호와 맞춘다.
fn id_and_tail(ctx: &Ctx, path: &Path, known: &BTreeSet<&str>) -> Option<(String, String)> {
    let name = ticket_name_at(ctx, path)?;
    let id = ticket_id_in_name(&name, |id| known.contains(id))?;
    let tail = name[id.len()..].to_string();
    Some((id, tail))
}

/// 번호를 바꾼 커밋에서 무엇을 거꾸로 할지. 지운 파일의 번호가 옛 번호이고 만든 파일의 번호가 새 번호다. 둘의 짝은 지금 티켓의 지난
/// 번호에서 찾으므로 그 뒤에 잡혔거나 글이 바뀌었어도 번호만 돌아간다.
pub fn numbers_back(ctx: &Ctx, found: &FixCommit) -> Result<Decided, PmError> {
    let (gone, made) = commit_moves(ctx, Place::Board, found.commit())?;
    let scanned = prefix_scan(&ctx.home, ctx.out, "undo")?;
    let known: BTreeSet<&str> = scanned.iter().flat_map(|ticket| ticket.ticket.formerly.iter().chain([&ticket.ticket.id])).map(String::as_str).collect();
    let read = |paths: Vec<PathBuf>| paths.iter().filter_map(|path| id_and_tail(ctx, path, &known)).collect::<Vec<_>>();
    let (gone, made) = (read(gone), read(made));
    let (mut ids, mut back, mut picked) = (Vec::new(), Vec::new(), Vec::<&ScannedTicket>::new());
    let mut change = Renumber::default();
    for (old, tail) in &gone {
        // 번호를 맞바꾼 커밋이면 지난 번호만으로는 되돌린 뒤인지 알 수 없어 이름의 나머지도 본다.
        let swapped = made.iter().any(|(new, _)| new == old);
        let was = |ticket: &&ScannedTicket| ticket.ticket.formerly.contains(old) && (!swapped || id_and_tail(ctx, &ticket.path, &known).is_some_and(|(_, now)| now == *tail));
        let holder = scanned.iter().find(was);
        match (holder, scanned.iter().find(|ticket| ticket.ticket.id == *old)) {
            (Some(ticket), _) if made.iter().any(|(new, _)| *new == ticket.ticket.id) => {
                ids.push((ticket.ticket.id.clone(), old.clone()));
                picked.push(ticket);
            }
            (_, Some(ticket)) => back.extend(ticket.ticket.formerly.iter().rev().find(|name| made.iter().any(|(new, _)| new == *name)).map(|new| (new.clone(), old.clone()))),
            (Some(ticket), None) => {
                let now = &ticket.ticket.id;
                let prefix = ticket_prefix(old).unwrap_or_else(|| NO_PREFIX_LABEL.to_string());
                change.blocked.push((old.clone(), format!("그 뒤에 번호가 {now} 로 또 바뀌었다. 옛 프리픽스로 돌리려면: `pm board prefix set {prefix} {now}`")));
            }
            (None, None) => change.blocked.push((old.clone(), "그 번호였던 티켓이 없다".to_string())),
        }
    }
    let held = held_by_others(ctx, &picked)?;
    ids.retain(|(new, _)| !held.iter().any(|(id, _)| id == new));
    change.blocked.extend(held);
    if ids.is_empty() && change.blocked.is_empty() {
        // 이 PC 의 기록이 아직 옛것이면 맞춘다.
        let swapped = back.iter().any(|(_, old)| back.iter().any(|(new, _)| new == old));
        if swapped || back.is_empty() {
            return Ok(Decided::Nothing("이미 되돌아가 있다".to_string()));
        }
        ids = back;
    }
    change.ids = ids;
    for (old, new) in &found.prefixes {
        match new {
            Some(new) => change.prefixes.push((new.clone(), Some(old.clone()))),
            None => change.notes.push(format!("{old} 를 쓰던 task 나 저장소의 기본 프리픽스는 돌아가지 않는다. {}", default_again(old, ""))),
        }
    }
    Ok(Decided::Go(Change::Tickets(change)))
}

/// 두 저장소에 걸친 고침의 board 몫. PM 홈의 겹침도 올리기 전에 알도록 함께 짜 본다.
pub fn plan_undo_fix(ctx: &Ctx, found: &FixCommit, edits: &mut Edits) -> Result<Fix, PmError> {
    let (place, commit) = match (&found.board, &found.home) {
        (Some(board), _) => (Place::Board, board),
        (None, Some(home)) => (Place::Home, home),
        (None, None) => return Err(EngineError::new("값 오류", "되돌릴 커밋이 없다").into()),
    };
    let mut fix = plan_undo(ctx, place, commit, edits)?;
    if let (true, Some(_), Some(home)) = (fix.blocked.is_empty(), &found.board, &found.home) {
        fix.blocked.extend(plan_undo(ctx, Place::Home, home, &mut Edits::in_place(ctx, Place::Home)?)?.blocked);
    }
    let mut subject = found.subject.as_str();
    while let Some((_, rest)) = subject.strip_prefix("undo ").and_then(|rest| rest.split_once(' ')) {
        subject = rest;
    }
    fix.subject = format!("{} {subject}", short(commit));
    Ok(fix)
}

/// 두 저장소에 걸친 고침의 PM 홈 몫. 함께 바뀌는 것의 줄을 준다.
pub fn plan_undo_home(ctx: &Ctx, found: &FixCommit, edits: &mut Edits) -> Result<Vec<String>, PmError> {
    let Some(home) = &found.home else { return Ok(Vec::new()) };
    let fix = plan_undo(ctx, Place::Home, home, edits)?;
    Ok(fix.changes.into_iter().map(|(label, line)| format!("{label} {line}")).chain(fix.also).collect())
}
