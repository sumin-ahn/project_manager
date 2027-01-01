//! task, 모듈, 세션, 티켓 번호와 프리픽스의 이름 바꾸기 (구현 설계 18장).
//!
//! 미리보기와 실행이 같은 계획 함수를 부른다. 공유 기록은 `record_push` 가 올리고, 이 PC 의 기록(`.local/`)에서 바꿀 것은 그 표식에 함께
//! 적는다. 원격이 받기 전에 끊기면 표식을 버리고, 받은 뒤면 다음 명령이 이어 끝낸다. 되돌리는 코드는 없다.

use crate::areas_store::{registered_prefixes, registered_repo_names, rename_prefix_cells};
use crate::board_dashboard::BOARD_FILE_NAME;
use crate::board_git;
use crate::cluster_store::BRANCH_KEY;
use crate::conf_store::{has_module_keys, move_module_keys};
use crate::ctx::Ctx;
use crate::doc_page_store::module_docs;
use crate::finish_git::current_branch;
use crate::fs::{file_identity_nofollow, force_unlink, hold_now, is_absent, is_dir, listed_names, read_text_keep_newlines, write_atomic_synced, FsError, HeldLock};
use crate::git::{called_process_error, BOARD_GIT_TIMEOUT};
use crate::lease_store::user_name;
use crate::manifest_store::read_manifest;
use crate::out::Out;
use crate::paths::{
    areas_file, assign_lock_file, display, leases_file, mail_file, names_lock_file, record_marker_file, rel_to_repo, resolve_lenient, slot_path, task_dir, task_todo_file, tasks_dir,
    ticket_tmp_dir, tickets_dir, wiki_dir,
};
use crate::pool_store::{edit_records, read_records, read_records_raw, records_from, records_text, with_lease_lock, Records};
use crate::prefix_registry::{prefix_scan, ScannedTicket};
use crate::record_push::{
    at, changed_paths, hold_lines, marker_text, push_board_and_home, push_record, reason, renamed_first, resume_rename, say_lines, Edits, Lines, Place, Planned, Recorded,
};
use crate::record_undo::short;
use crate::stores::rounds_dir_for_ticket;
use crate::task_store::{task_archive_candidates, ENDED_DIR_NAME};
use crate::ticket_store::{all_clusters, canonical_ticket_id, cluster_record_path, cluster_tickets, clusters_dir, sorted_glob};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::home::Home;
use pm_core::platform::Os;
use pm_core::prefix_rules::{IdMap, NO_PREFIX_LABEL};
use pm_core::rename_rules::{module_links, moved_claims, moved_needs, moved_session, set_former, with_former, Places, Words};
use pm_core::session_rules::{named_in, previous_name, split_task};
use pm_core::shell_render::shlex_quote;
use pm_core::task_rules::validate_task_name;
use pm_core::ticket_rules::{fold_key, ticket_id_in_name, ticket_id_number, ticket_prefix, ACTIVE_STATUS_DIRS};
use pm_core::worktree_records::{SessionRow, Work, LEASE_STATE_LEASED};
use pm_pycompat::pyjson::{dumps, loads, JValue, JsonLayout};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn stopped(text: impl std::fmt::Display) -> PmError {
    PmError::Reject(format!("멈춤: {text}"))
}

fn fs_error(error: FsError) -> PmError {
    EngineError::from(error).into()
}

fn io_error(error: std::io::Error, path: &Path) -> PmError {
    fs_error(FsError::io(error, path))
}

// ── 이 PC 의 기록 ───────────────────────────────────────────────────────────

/// 이 PC 의 기록에서 바꿀 것. 표식에 그대로 적힌다.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Here {
    pub ids: IdMap,
    /// 바뀌는 티켓의 (옛 번호, 확장자를 뺀 파일 이름). 글 속의 파일 이름을 고친다.
    pub stems: Vec<(String, String)>,
    /// (옛 접두, 새 접두).
    pub prefixes: Vec<(String, Option<String>)>,
    pub task: Option<(String, String)>,
    /// (옛 모듈, 새 모듈)과 문서의 (옛 경로, 새 경로).
    pub module: Option<[(String, String); 2]>,
    /// git 이 무시하는 PM 홈 문서(홈 기준 상대 경로, `/` 구분).
    pub docs: Vec<String>,
    /// 밀거나 맞바꾼 뒤의 (번호, 그 티켓). 대여 기록의 `numbers` 에 적는다.
    pub numbers: Vec<(String, String)>,
}

fn pair((old, new): &(String, String)) -> JValue {
    JValue::Arr(vec![JValue::Str(old.clone()), JValue::Str(new.clone())])
}

fn read_pair(value: &JValue) -> Option<(String, String)> {
    let JValue::Arr(items) = value else { return None };
    let [JValue::Str(old), JValue::Str(new)] = items.as_slice() else { return None };
    Some((old.clone(), new.clone()))
}

fn read_list<T>(value: Option<&JValue>, read: impl Fn(&JValue) -> Option<T>) -> Option<Vec<T>> {
    let Some(JValue::Arr(items)) = value else { return None };
    items.iter().map(read).collect()
}

impl Here {
    pub(crate) fn to_json(&self) -> JValue {
        let pairs = |pairs: &[(String, String)]| JValue::Arr(pairs.iter().map(pair).collect());
        let prefix = |(old, new): &(String, Option<String>)| JValue::Arr(vec![JValue::Str(old.clone()), new.clone().map_or(JValue::Null, JValue::Str)]);
        JValue::Obj(vec![
            ("ids".to_string(), pairs(&self.ids)),
            ("stems".to_string(), pairs(&self.stems)),
            ("prefixes".to_string(), JValue::Arr(self.prefixes.iter().map(prefix).collect())),
            ("task".to_string(), self.task.as_ref().map_or(JValue::Null, pair)),
            ("module".to_string(), self.module.as_ref().map_or(JValue::Null, |module| pairs(module))),
            ("docs".to_string(), JValue::Arr(self.docs.iter().cloned().map(JValue::Str).collect())),
            ("numbers".to_string(), pairs(&self.numbers)),
        ])
    }

    pub(crate) fn from_json(value: &JValue) -> Option<Here> {
        let prefix = |value: &JValue| {
            let JValue::Arr(items) = value else { return None };
            match items.as_slice() {
                [JValue::Str(old), JValue::Null] => Some((old.clone(), None)),
                [JValue::Str(old), JValue::Str(new)] => Some((old.clone(), Some(new.clone()))),
                _ => None,
            }
        };
        Some(Here {
            ids: read_list(value.get("ids"), read_pair)?,
            stems: read_list(value.get("stems"), read_pair)?,
            prefixes: read_list(value.get("prefixes"), prefix)?,
            task: match value.get("task")? {
                JValue::Null => None,
                task => Some(read_pair(task)?),
            },
            module: match value.get("module")? {
                JValue::Null => None,
                module => Some(read_list(Some(module), read_pair)?.try_into().ok()?),
            },
            docs: read_list(value.get("docs"), |doc| doc.as_str().map(str::to_string))?,
            numbers: read_list(value.get("numbers"), read_pair)?,
        })
    }

    fn words(&self) -> Words {
        Words::new(&self.ids, &self.stems)
    }

    /// 대여 기록의 칸에 접두, task, 모듈의 이름을 고친다. 이미 고친 기록이면 그대로다.
    fn change_records(&self, records: &mut Records) {
        records.numbers.retain(|(id, _)| !self.ids.iter().any(|(old, new)| old == id || new == id));
        records.numbers.extend(self.numbers.iter().cloned());
        for task in &mut records.tasks {
            if let Some((_, new)) = self.prefixes.iter().find(|(old, _)| fold_key(task.prefix.as_deref()) == fold_key(Some(old))) {
                task.prefix.clone_from(new);
            }
        }
        if let Some((old, new)) = &self.task {
            for task in records.tasks.iter_mut().filter(|task| task.name == *old) {
                task.formerly = with_former(&task.formerly, old, new);
                task.name.clone_from(new);
            }
            records.leases.iter_mut().filter(|lease| lease.session == *old).for_each(|lease| lease.session.clone_from(new));
            records.sessions.iter_mut().filter(|row| row.task == *old).for_each(|row| row.task.clone_from(new));
        }
        if let Some([(old, new), (old_path, new_path)]) = &self.module {
            for row in &mut records.sessions {
                if let Some(name) = moved_session(&row.name, old, new) {
                    row.formerly = with_former(&row.formerly, &row.name, &name);
                    row.name = name;
                }
                for work in &mut row.work {
                    if work.module.as_ref() == Some(old) {
                        work.module = Some(new.clone());
                    }
                    if work.doc.as_ref() == Some(old_path) {
                        work.doc = Some(new_path.clone());
                    }
                }
            }
            for waiting in records.leases.iter_mut().flat_map(|lease| &mut lease.waiting) {
                if let Some(name) = moved_session(&waiting.name, old, new) {
                    waiting.name = name;
                }
            }
            records.home_editing.iter_mut().filter(|(path, _)| path == old_path).for_each(|(path, _)| path.clone_from(new_path));
        }
    }
}

/// 이 PC 에서 바뀌는 파일의 새 글과 옮길 폴더. 옮길 폴더 안의 파일은 새 자리의 경로다.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Changes {
    files: Vec<(PathBuf, String)>,
    moves: Vec<(PathBuf, PathBuf)>,
}

impl Changes {
    fn is_empty(&self) -> bool {
        self.files.is_empty() && self.moves.is_empty()
    }
}

fn optional_text(path: &Path) -> Result<Option<String>, PmError> {
    match read_text_keep_newlines(path) {
        Ok(text) => Ok(Some(text)),
        Err(FsError::Io { error, .. }) if is_absent(&error) => Ok(None),
        Err(error) => Err(stopped(format!("{} 를 읽지 못했다: {error}", display(path)))),
    }
}

fn json_text(path: &Path, text: &str) -> Result<JValue, PmError> {
    loads(text).map_err(|error| stopped(format!("{} 를 읽지 못했다: {}", display(path), error.message)))
}

/// 바뀌는 파일과 새 글. 쓰지 않는다. 읽지 못하는 기록이 있으면 오류다.
pub(crate) fn here_files(home: &Home, here: &Here) -> Result<Changes, PmError> {
    let words = here.words();
    let mut changes = Changes::default();
    let raw = read_records_raw(home).map_err(EngineError::from)?;
    let mut value = JValue::Obj(raw);
    let numbered_text = words.json(&mut value);
    let JValue::Obj(raw) = value else { unreachable!("객체로 만들었다") };
    let numbered = records_from(home, raw.clone()).map_err(EngineError::from)?;
    let mut records = numbered.clone();
    here.change_records(&mut records);
    if numbered_text || records != numbered {
        let top = if records == numbered { raw } else { records.changed_top(&numbered) };
        changes.files.push((leases_file(home), records_text(&top)));
    }
    // 다른 task 의 세션이 받은 편지에는 보낸 task 가 적힌다. 받은 쪽은 그 이름으로 답한다.
    let moved_name = |name: &JValue| {
        let ((old, new), (name, task)) = (here.task.as_ref()?, split_task(name.as_str()?));
        (task == Some(old)).then(|| JValue::Str(named_in(name, new)))
    };
    if !here.ids.is_empty() || here.task.is_some() {
        let mail = mail_file(home);
        if let Some(text) = optional_text(&mail)? {
            let mut moved = false;
            let mut new = String::with_capacity(text.len());
            for line in text.split_inclusive('\n') {
                let bare = line.trim_end();
                let mut value = if bare.is_empty() { JValue::Null } else { json_text(&mail, bare)? };
                let mut changed = words.json(&mut value);
                if let JValue::Obj(row) = &mut value {
                    for (_, names) in row.iter_mut().filter(|(key, _)| key == "names") {
                        let JValue::Arr(names) = names else { continue };
                        for name in names.iter_mut() {
                            if let Some(new) = moved_name(name) {
                                *name = new;
                                changed = true;
                            }
                        }
                    }
                }
                if changed {
                    moved = true;
                    new.push_str(&dumps(&value, JsonLayout::OneLine));
                    new.push_str(&line[bare.len()..]);
                } else {
                    new.push_str(line);
                }
            }
            if moved {
                changes.files.push((mail, new));
            }
        }
    }
    if !here.ids.is_empty() {
        let ended = tasks_dir(home).join(ENDED_DIR_NAME);
        for folder in [tasks_dir(home), ended] {
            for name in listed_names(&folder).map_err(fs_error)?.iter().filter(|name| *name != ENDED_DIR_NAME) {
                let path = folder.join(name).join(TODO_FILE);
                let Some(text) = optional_text(&path)? else { continue };
                let mut value = json_text(&path, &text)?;
                if words.json(&mut value) {
                    changes.files.push((path, dumps(&value, JsonLayout::Indent2) + "\n"));
                }
            }
        }
        for doc in &here.docs {
            let path = home.root.join(doc);
            let mut places = Places::default();
            let new = optional_text(&path)?.map(|text| words.document(&text, &mut places));
            changes.files.extend(new.filter(|_| places.changed > 0).map(|new| (path, new)));
        }
    }
    for (old, new) in &here.ids {
        let set_aside = set_aside(home, new);
        if is_dir(&ticket_tmp_dir(home, old)).map_err(fs_error)? || is_dir(&set_aside).map_err(fs_error)? {
            changes.moves.push((set_aside, ticket_tmp_dir(home, new)));
        }
    }
    if let Some((old, new)) = &here.task {
        let (from, to) = (task_dir(home, old), task_dir(home, new));
        if is_dir(&from).map_err(fs_error)? {
            // 할 일은 언제나 새 자리에 적는다. 옛 폴더를 옮기지 못해도 잃지 않는다.
            if let Some(text) = optional_text(&task_todo_file(home, old))?.filter(|_| !task_todo_file(home, new).exists()) {
                changes.files.push((task_todo_file(home, new), text));
            }
            changes.moves.push((from, to));
        }
    }
    Ok(changes)
}

const TODO_FILE: &str = "todo.json";

/// 새 번호로 옮기기 전에 임시 폴더를 비켜 두는 자리. 맞바꾸거나 미는 번호는 새 자리에 다른 티켓의 폴더가 있다.
fn set_aside(home: &Home, new: &str) -> PathBuf {
    ticket_tmp_dir(home, &format!("{new}.moving"))
}

// ── 표식의 뒤 두 꼴 ─────────────────────────────────────────────────────────

/// 정해지고 저장소를 맞춘 뒤의 표식. 적힌 글을 모두 쓰면 지운다.
pub(crate) const FILES_KEY: &str = "files";
const MOVES_KEY: &str = "moves";
const SAID_KEY: &str = "rename";
/// 알릴 수 없는 쪽(훅)이 끝냈을 때 남기는 표식. 값은 알릴 글이다.
pub(crate) const DONE_KEY: &str = "done";

fn relative(home: &Home, path: &Path) -> Result<JValue, PmError> {
    let rel = path.strip_prefix(&home.root).map_err(|_| EngineError::new("경로 오류", format!("{} 는 PM 홈의 파일이 아니다", display(path))))?;
    Ok(JValue::Str(rel.iter().map(|part| part.to_string_lossy()).collect::<Vec<_>>().join("/")))
}

fn absolute(home: &Home, rel: &str) -> PathBuf {
    rel.split('/').fold(home.root.clone(), |path, part| path.join(part))
}

fn write_marker(marker: &Path, row: Vec<(String, JValue)>) -> Result<(), PmError> {
    write_atomic_synced(marker, dumps(&JValue::Obj(row), JsonLayout::OneLine).as_bytes()).map_err(fs_error)
}

/// 정해진 이름 바꾸기를 이 PC 의 기록에 맞추고 표식을 지운다. 옮기지 못한 폴더가 있으면 알릴 글이다.
pub(crate) fn apply_here(home: &Home, marker: &Path, said: &str, here: &Here) -> Result<Vec<String>, PmError> {
    with_lease_lock(home, || {
        at(&home.root, "here:before");
        let changes = here_files(home, here)?;
        let files = changes.files.iter().map(|(path, text)| Ok(JValue::Arr(vec![relative(home, path)?, JValue::Str(text.clone())]))).collect::<Result<Vec<_>, PmError>>()?;
        let moves = changes.moves.iter().map(|(from, to)| Ok(JValue::Arr(vec![relative(home, from)?, relative(home, to)?]))).collect::<Result<Vec<_>, PmError>>()?;
        // 이 표식을 쓰기 전에 모두 비켜 둔다. 쓴 뒤에는 옛 자리에 새 번호의 것이 들어와, 끊겼을 때 둘을 가릴 수 없다.
        let aside: Vec<(PathBuf, PathBuf)> = here.ids.iter().map(|(old, new)| (ticket_tmp_dir(home, old), set_aside(home, new))).collect();
        let mut notes = move_folders(home, &aside, "here:one-aside")?;
        at(&home.root, "here:set-aside");
        write_marker(marker, vec![(SAID_KEY.into(), JValue::Str(said.into())), (FILES_KEY.into(), JValue::Arr(files)), (MOVES_KEY.into(), JValue::Arr(moves))])?;
        at(&home.root, "here:listed");
        notes.extend(write_changes(home, &changes)?);
        at(&home.root, "here:replaced");
        force_unlink(marker, true).map_err(fs_error)?;
        Ok(notes)
    })
}

/// 폴더를 차례로 옮긴다. 남은 파일이 있으면 알릴 글이다.
fn move_folders(home: &Home, moves: &[(PathBuf, PathBuf)], point: &str) -> Result<Vec<String>, PmError> {
    let mut notes = Vec::new();
    for (from, to) in moves {
        if !move_folder(from, to)? {
            let shown = rel_to_repo(home, from).replace('\\', "/");
            notes.push(format!("{shown} 의 남은 파일을 옮기지 못했다. 그 파일을 연 프로그램을 닫고 같은 명령을 다시 부른다"));
        }
        at(&home.root, point);
    }
    Ok(notes)
}

/// 폴더를 옮기고 파일을 하나씩 바꿔 끼운다. 몇 번을 다시 해도 결과가 같다.
fn write_changes(home: &Home, changes: &Changes) -> Result<Vec<String>, PmError> {
    let notes = move_folders(home, &changes.moves, "here:after-one-folder")?;
    for (path, text) in &changes.files {
        write_atomic_synced(path, text.as_bytes()).map_err(fs_error)?;
        at(&home.root, "here:after-one-file");
    }
    Ok(notes)
}

/// 새 폴더가 없으면 이름을 바꾸고, 있거나 바꾸지 못하면 안의 것을 하나씩 옮긴다. 남은 것이 있으면 거짓이다.
fn move_folder(from: &Path, to: &Path) -> Result<bool, PmError> {
    if !is_dir(from).map_err(fs_error)? {
        return Ok(true);
    }
    let identity = |path: &Path| file_identity_nofollow(path).map_err(|error| io_error(error, path));
    if !is_dir(to).map_err(fs_error)? {
        if std::fs::rename(from, to).is_ok() {
            return Ok(true);
        }
    } else if identity(from)? == identity(to)? {
        // 대소문자만 다른 이름은 옛 폴더 자신이다. 안의 것을 옮기면 자신을 지운다.
        return Ok(std::fs::rename(from, to).is_ok());
    }
    std::fs::create_dir_all(to).map_err(|error| io_error(error, to))?;
    let mut left = false;
    for name in listed_names(from).map_err(fs_error)? {
        let (old, new) = (from.join(&name), to.join(&name));
        let moved = match std::fs::symlink_metadata(&new) {
            Err(error) if is_absent(&error) => std::fs::rename(&old, &new).is_ok(),
            // 할 일은 이미 새 자리에 적었다.
            _ => name == TODO_FILE && std::fs::remove_file(&old).is_ok(),
        };
        left |= !moved;
    }
    Ok(!left && std::fs::remove_dir(from).is_ok())
}

/// `files` 꼴의 표식을 읽는다. 다른 꼴이면 None.
fn listed(home: &Home, marker: &Path) -> Result<Option<(String, Changes)>, PmError> {
    let Some(text) = marker_text(marker)? else { return Ok(None) };
    // 깨진 표식은 쓰는 명령이 그 까닭으로 멈춘다.
    let Some(row) = loads(&text).ok().filter(|row| row.get(FILES_KEY).is_some()) else { return Ok(None) };
    let read = || {
        Some((
            row.get(SAID_KEY)?.as_str()?.to_string(),
            Changes {
                files: read_list(row.get(FILES_KEY), read_pair)?.into_iter().map(|(path, text)| (absolute(home, &path), text)).collect(),
                moves: read_list(row.get(MOVES_KEY), read_pair)?.into_iter().map(|(from, to)| (absolute(home, &from), absolute(home, &to))).collect(),
            },
        ))
    };
    let broken = || stopped(format!("앞의 이름 바꾸기가 남긴 표식이 깨졌다: {}. 이 파일을 지우고 같은 이름 바꾸기를 다시 부른다", display(marker)));
    read().map(Some).ok_or_else(broken)
}

fn markers(home: &Home) -> [PathBuf; 2] {
    [true, false].map(|board| record_marker_file(home, board))
}

/// 새 글을 다 적은 뒤에 끊긴 것이 있는가.
pub(crate) fn left(home: &Home) -> Result<bool, PmError> {
    for marker in markers(home) {
        if listed(home, &marker)?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// 그것을 끝내고 알릴 글을 남긴다. 대여 기록 잠금 안에서만 부른다.
pub(crate) fn finish_left(home: &Home) -> Result<(), PmError> {
    for marker in markers(home) {
        if let Some((said, changes)) = listed(home, &marker)? {
            let notes = write_changes(home, &changes)?;
            let said = std::iter::once(said).chain(notes).collect::<Vec<_>>().join("\n");
            write_marker(&marker, vec![(DONE_KEY.into(), JValue::Str(said))])?;
        }
    }
    Ok(())
}

/// 다른 함수가 끝내 둔 이름 바꾸기의 글. 한 번 주고 지운다.
pub(crate) fn take_notice(marker: &Path) -> Result<Option<String>, PmError> {
    let row = marker_text(marker)?.and_then(|text| loads(&text).ok());
    let Some(said) = row.and_then(|row| row.get(DONE_KEY).and_then(JValue::as_str).map(str::to_string)) else { return Ok(None) };
    force_unlink(marker, true).map_err(fs_error)?;
    Ok(Some(said))
}

// ── 무엇을 바꿀지 ───────────────────────────────────────────────────────────

/// 바꿀 이름 하나나 번호들.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Tickets(Renumber),
    Task { old: String, new: String },
    Module { old: String, new: String },
    /// 세션 하나의 `#` 뒤.
    Mark { task: String, old: String, new: String },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Renumber {
    pub ids: IdMap,
    /// (옛 프리픽스, 새 프리픽스). 프리픽스를 통째로 바꿀 때만 적는다.
    pub prefixes: Vec<(String, Option<String>)>,
    /// 새로 생기는 프리픽스. 사용자가 확인한 값이 있어야 실행한다.
    pub approval: Option<String>,
    /// (번호, 까닭과 대신 할 명령). 비어 있지 않으면 미리보기만 된다.
    pub blocked: Vec<(String, String)>,
    /// `blocked` 가 있을 때 할 수 있는 것만의 명령.
    pub rest: Option<String>,
    /// 결과에 덧붙일 줄(건너뛴 티켓, 돌아가지 않는 것).
    pub notes: Vec<String>,
}

impl Renumber {
    /// 바꿀 것이 없고 까닭만 있는가.
    fn is_empty(&self) -> bool {
        self.ids.is_empty() && self.prefixes.is_empty()
    }
}

impl Change {
    fn is_blocked(&self) -> bool {
        matches!(self, Change::Tickets(change) if !change.blocked.is_empty())
    }
}

/// 무엇을 바꿀지 정한 결과. `Nothing` 은 바꿀 것이 없는 까닭이고, `Stop` 은 까닭을 낸 뒤의 종료 코드다.
pub enum Decided {
    Go(Change),
    Nothing(String),
    Stop(Exit),
}

pub struct Request<'a> {
    /// 다시 칠 수 있는 명령. 미리보기의 `실행` 줄이다.
    pub command: String,
    /// 지금 기록을 보고 정한다. 원격이 앞서면 다시 불린다.
    pub decide: &'a dyn Fn(&Ctx) -> Result<Decided, PmError>,
}

/// 이름이나 맡은 일이 바뀌는 세션.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Affected {
    pub name: String,
    pub work: Vec<String>,
}

/// 바꿀 것, 또는 바꾼 것.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    pub changes: Vec<(String, String)>,
    pub tickets: usize,
    pub rounds: usize,
    /// 멤버가 바뀌는 묶음.
    pub clusters: Vec<String>,
    /// 이름이 바뀌지 않는 파일의 글에서 고치는 곳과 그 파일의 수.
    pub places: usize,
    pub files: usize,
    pub sessions: Vec<Affected>,
    /// 쓰던 글이 함께 올라가는 파일(홈 기준 상대 경로).
    pub editing: Vec<String>,
    pub kept: Vec<String>,
    /// 새 프리픽스가 생기면 `--user-ack` 에 줄 값.
    pub approval: Option<String>,
    /// 그 프리픽스를 전에 쓴 적이 있는가.
    again: bool,
    blocked: Vec<(String, String)>,
    rest: Option<String>,
    said: Vec<String>,
    /// 커밋 글의 본문. 되돌릴 때 읽는다.
    record: Vec<String>,
    /// 되돌리는 명령에 적는 커밋. 번호를 바꿨을 때만 있다.
    commit: Option<String>,
    /// 원격까지 가지 못했거나 이어서 할 일이 남았을 때의 글.
    pub notes: Vec<String>,
    /// 공유 기록은 이미 바뀌어 있다. 값은 이 PC 의 기록에 맞출 것이 있는가이다.
    already: Option<bool>,
    /// 바꿀 것이 없는 까닭.
    nothing: Option<String>,
    /// 다른 이름의 일부라 둔 번호.
    left: Places,
    /// 올릴 수 없는 PM 홈 문서. 이 PC 의 몫이 고친다.
    ignored: Vec<PathBuf>,
    /// 바뀌는 티켓의 (옛 번호, 확장자를 뺀 파일 이름).
    stems: Vec<(String, String)>,
}

/// 앞의 셋과 나머지의 수.
const SAID_PAIRS: usize = 3;
const SHOWN_PAIRS: usize = 5;

fn shown_pairs(pairs: &[(String, String)], limit: usize) -> String {
    let more = if pairs.len() > limit { format!(" 등 {}개", pairs.len()) } else { String::new() };
    pairs.iter().take(limit).map(|(old, new)| format!("{old} → {new}")).collect::<Vec<_>>().join(", ") + &more
}

impl Summary {
    fn unchanged(why: String) -> Summary {
        Summary { nothing: Some(why), ..Summary::default() }
    }

    pub fn lines(&self, done: bool, command: &str) -> Vec<String> {
        if let Some(why) = &self.nothing {
            return why.lines().map(str::to_string).collect();
        }
        if let Some(local) = self.already {
            let olds: Vec<String> = if self.changes.len() > SHOWN_PAIRS {
                vec![format!("이미 바뀌었다: {}", shown_pairs(&self.changes, SHOWN_PAIRS))]
            } else {
                self.changes.iter().map(|(old, new)| format!("{old} 는 이미 {new} 로 바뀌었다")).collect()
            };
            let rest = match (local, done) {
                (true, true) => "이 PC 의 기록을 맞췄다",
                (true, false) => "이 PC 의 기록만 맞춘다",
                (false, _) => "바꿀 것이 없다",
            };
            return olds.into_iter().chain([rest.to_string()]).chain(self.said.iter().chain(&self.notes).cloned()).collect();
        }
        let blocked = !self.blocked.is_empty();
        let mut lines = Vec::new();
        if !self.changes.is_empty() || !self.said.is_empty() {
            lines.push(if done && !blocked { "바꾼 것" } else { "바꿀 것" }.to_string());
        }
        let mut line = |text: String| lines.push(format!("  {text}"));
        if !self.changes.is_empty() {
            line(shown_pairs(&self.changes, SHOWN_PAIRS));
        }
        let mut counts = Vec::new();
        for (count, name) in [(self.tickets, "티켓"), (self.rounds, "라운드 폴더")] {
            counts.extend((count > 0).then(|| format!("{name} {count}")));
        }
        counts.extend((!self.clusters.is_empty()).then(|| format!("묶음 {} 의 멤버", self.clusters.join(", "))));
        counts.extend((self.files > 0).then(|| format!("다른 티켓과 문서의 글 {}곳 (파일 {}개)", self.places, self.files)));
        if !counts.is_empty() {
            line(counts.join(", "));
        }
        if !self.sessions.is_empty() {
            let session = |row: &Affected| if row.work.is_empty() { row.name.clone() } else { format!("{} ({})", row.name, row.work.join(", ")) };
            line(format!("도는 세션의 이름이나 맡은 일: {}", self.sessions.iter().map(session).collect::<Vec<_>>().join(", ")));
        }
        if !self.editing.is_empty() {
            line(format!("쓰던 글이 함께 올라가는 파일: {}", self.editing.join(", ")));
        }
        if let Some(prefix) = &self.approval {
            line(match (self.again, done && !blocked) {
                (false, true) => format!("새 프리픽스 {prefix} 가 생겼다"),
                (false, false) => format!("새 프리픽스 {prefix} 가 생긴다. 사용자가 확인하면 실행한다"),
                (true, true) => format!("전에 쓰던 프리픽스 {prefix} 를 다시 쓴다"),
                (true, false) => format!("전에 쓰던 프리픽스 {prefix} 를 다시 쓴다. 사용자가 확인하면 실행한다"),
            });
        }
        self.said.iter().cloned().for_each(line);
        if blocked {
            lines.push("못 하는 것".to_string());
            lines.extend(self.blocked.iter().map(|(id, why)| format!("  {id}: {why}")));
            lines.extend(Some(self.run_command(command)).filter(|command| !command.is_empty()).map(|command| format!("할 수 있는 것만: `{command}`")));
            lines.extend(done.then(|| "바뀐 것 없음".to_string()));
            return lines;
        }
        lines.push("그대로 두는 것".to_string());
        lines.extend(self.kept.iter().map(|text| format!("  {text}")));
        lines.extend(self.notes.iter().cloned());
        if done {
            lines.extend(self.commit.iter().map(|commit| format!("되돌리기: `pm undo {commit}`")));
        } else {
            lines.push(format!("실행: `{}`", self.run_command(command)));
        }
        lines
    }

    /// 아무것도 바꾸지 않고 못 하는 것만 보이는가.
    pub fn is_blocked(&self) -> bool {
        !self.blocked.is_empty()
    }

    /// 막혔으면 할 수 있는 것만의 명령. 없으면 빈 글이다.
    fn run_command(&self, command: &str) -> String {
        let command = if self.is_blocked() { self.rest.as_deref().unwrap_or_default() } else { command };
        match self.approval.as_ref().filter(|_| !command.is_empty()) {
            Some(prefix) => format!("{command} --user-ack {}", shlex_quote(prefix)),
            None => command.to_string(),
        }
    }

    /// 관리자 앱의 창이 읽는 미리보기나 결과. `lines` 는 사람에게 보이는 글 그대로다.
    pub fn json(&self, command: &str, done: bool) -> JValue {
        let text = |text: &str| JValue::Str(text.to_string());
        let last = match &self.commit {
            _ if !done => ("command", JValue::Str(self.run_command(command))),
            Some(commit) => ("undo", JValue::Arr(vec![text("undo"), text(commit)])),
            None => ("undo", JValue::Null),
        };
        let fields = [
            ("changes", JValue::Arr(self.changes.iter().map(pair).collect())),
            ("lines", JValue::Arr(self.lines(done, command).into_iter().map(JValue::Str).collect())),
            last,
            ("blocked", JValue::Arr(self.blocked.iter().map(pair).collect())),
        ];
        JValue::Obj(fields.into_iter().map(|(key, value)| (key.to_string(), value)).collect())
    }
}

/// 쓰기 앞의 거절.
fn refused(text: impl std::fmt::Display) -> PmError {
    stopped(format!("{text}\n바뀐 것 없음"))
}

const KEPT_COMMITS: &str = "지난 커밋의 글, 브랜치와 태그의 이름(원격 포함), 하네스의 대화 기록";
const KEPT_SCREEN: &str = "하네스의 대화 기록과 화면에 보이는 이름";

// ── 고칠 파일 ───────────────────────────────────────────────────────────────

pub(crate) fn has_markdown_name(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
}

/// 폴더 아래의 파일. 폴더 링크는 따라가지 않는다. 폴더가 없으면 비었다.
pub(crate) fn files_under(folder: &Path) -> Result<Vec<PathBuf>, PmError> {
    let mut found = Vec::new();
    let mut folders = vec![folder.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for name in listed_names(&folder).map_err(fs_error)? {
            let path = folder.join(name);
            let kind = std::fs::symlink_metadata(&path).map_err(|error| io_error(error, &path))?.file_type();
            if kind.is_dir() { folders.push(path) } else { found.push(path) }
        }
    }
    found.sort();
    Ok(found)
}

/// 출하 문서의 자리(파일이나 폴더, 홈 기준). 고치면 갱신이 사용자가 고친 파일로 본다.
pub(crate) fn shipped(home: &Home) -> Result<Vec<PathBuf>, PmError> {
    let manifest = home.root.join(".project_manager").join("engine.manifest");
    if !crate::fs::is_file(&manifest).map_err(fs_error)? {
        return Ok(Vec::new());
    }
    let entries = read_manifest(&manifest).map_err(fs_error)?;
    Ok(entries.into_iter().filter(|entry| !entry.target_owned).map(|entry| absolute(home, entry.path.trim_end_matches('/'))).collect())
}

/// 글을 고치는 PM 홈 문서 — `wiki/` 와 `log/` 의 md, 홈 뿌리의 추적하는 md. board 의 파일, 출하 문서, 쓸 때마다 다시 그리는 현황 파일은 뺀다.
pub(crate) fn home_documents(ctx: &Ctx) -> Result<Vec<PathBuf>, PmError> {
    let home = &ctx.home;
    let (shipped, tickets, dashboard) = (shipped(home)?, tickets_dir(home), wiki_dir(home).join(BOARD_FILE_NAME));
    let mut found = files_under(&wiki_dir(home))?;
    found.extend(files_under(&home.root.join(".project_manager").join("log"))?);
    let top: Vec<String> = listed_names(&home.root).map_err(fs_error)?.into_iter().filter(|name| has_markdown_name(Path::new(name))).collect();
    if !top.is_empty() {
        let args: Vec<&str> = ["--literal-pathspecs", "ls-files", "-z", "--"].into_iter().chain(top.iter().map(String::as_str)).collect();
        let output = ctx.git.run(&home.root, &args, &[], Some(BOARD_GIT_TIMEOUT)).map_err(EngineError::from)?;
        if output.code != 0 {
            return Err(called_process_error(&home.root, &args, &output).into());
        }
        found.extend(output.stdout.split('\0').filter(|name| !name.is_empty()).map(|name| home.root.join(name)));
    }
    found.retain(|path| has_markdown_name(path) && !path.starts_with(&tickets) && *path != dashboard && !shipped.iter().any(|entry| path.starts_with(entry)));
    // 목록의 다른 파일을 가리키는 링크는 그 파일로 고쳐진다.
    let (mut files, mut links) = (Vec::new(), Vec::new());
    for path in found {
        let linked = std::fs::symlink_metadata(&path).map_err(|error| io_error(error, &path))?.file_type().is_symlink();
        if linked { links.push(path) } else { files.push(path) }
    }
    if !links.is_empty() {
        let real = files.iter().map(|path| resolve_lenient(path)).collect::<Result<BTreeSet<PathBuf>, EngineError>>()?;
        for path in links {
            if !real.contains(&resolve_lenient(&path)?) {
                files.push(path);
            }
        }
    }
    Ok(files)
}

/// 고칠 문서의 글. 링크는 바뀔 때만 멈춘다.
pub(crate) fn document_text(edits: &mut Edits, path: &Path) -> Result<String, PmError> {
    let linked = std::fs::symlink_metadata(path).map_err(|error| io_error(error, path))?.file_type().is_symlink();
    let bytes = if linked { std::fs::read(path).map_err(|error| io_error(error, path))? } else { edits.read(path)?.unwrap_or_default() };
    String::from_utf8(bytes).map_err(|_| refused(format!("{} 는 UTF-8 이 아니라 고칠 수 없다", display(path))))
}

/// 두 저장소에서 쓰던 글이 있는 파일 가운데 고치는 것.
pub(crate) fn being_edited(ctx: &Ctx, place: Place, edits: &Edits) -> Result<Vec<String>, PmError> {
    let changed = edits.changed_files();
    if changed.is_empty() {
        return Ok(Vec::new());
    }
    let here: BTreeSet<PathBuf> = changed_paths(ctx, place, None)?.into_iter().collect();
    Ok(changed.iter().filter(|path| here.contains(*path)).map(|path| rel_to_repo(&ctx.home, path).replace('\\', "/")).collect())
}

/// 이 PC 에서 도는 세션 가운데 `pick` 이 고른 일이 있는 것.
fn sessions_with(records: &Records, pick: impl Fn(&SessionRow, &Work) -> bool) -> Vec<Affected> {
    let rows = records.sessions.iter().map(|row| (row, row.work.iter().filter(|work| pick(row, work)).map(|work| work.target().to_string()).collect::<Vec<_>>()));
    rows.filter(|(_, work)| !work.is_empty()).map(|(row, work)| Affected { name: row.name.clone(), work }).collect()
}

pub(crate) fn records_now(ctx: &Ctx) -> Result<Records, PmError> {
    Ok(read_records(&ctx.home).map_err(EngineError::from)?)
}

// ── 번호와 프리픽스 ─────────────────────────────────────────────────────────────

/// 번호가 겹치는가를 견주는 값. 자릿수와 프리픽스의 대소문자는 보지 않는다.
fn number_key(id: &str) -> Result<(Option<String>, Option<u64>), PmError> {
    Ok((fold_key(ticket_prefix(id).as_deref()), ticket_id_number(id)?))
}

/// 다른 사용자나 이 PC 에 없는 task 가 잡은 산 티켓과 그 까닭. 그 세션의 기록은 고칠 수 없다.
pub fn held_by_others(ctx: &Ctx, tickets: &[&ScannedTicket]) -> Result<Vec<(String, String)>, PmError> {
    let held = held(ctx, &records_now(ctx)?, tickets)?;
    Ok(held.into_iter().map(|ticket| (ticket.ticket.id.clone(), format!("{} 이 잡았다. 그쪽이 놓거나 끝낸 뒤에 바꾼다", ticket.claimed_by))).collect())
}

fn held<'a>(ctx: &Ctx, records: &Records, tickets: &[&'a ScannedTicket]) -> Result<Vec<&'a ScannedTicket>, PmError> {
    let me = user_name(&ctx.home, ctx.git, None)?;
    let mine = |owner: &str| {
        let (user, task) = owner.rsplit_once('/').map_or((None, owner), |(user, task)| (Some(user), task));
        user.is_none_or(|user| me.as_deref() == Some(user)) && records.tasks.iter().any(|row| row.name == task)
    };
    Ok(tickets.iter().copied().filter(|ticket| ticket.is_active() && !ticket.claimed_by.is_empty() && !mine(&ticket.claimed_by)).collect())
}

fn refuse_held_by_others(ctx: &Ctx, records: &Records, tickets: &[&ScannedTicket]) -> Result<(), PmError> {
    match held(ctx, records, tickets)?.as_slice() {
        [] => Ok(()),
        [ticket] => Err(refused(format!("{} 는 {} 이 잡았다. 그쪽이 놓거나 끝낸 뒤에 바꾼다", ticket.ticket.id, ticket.claimed_by))),
        several => {
            let shown: Vec<String> = several.iter().take(SHOWN_PAIRS).map(|ticket| format!("{} ({})", ticket.ticket.id, ticket.claimed_by)).collect();
            Err(refused(format!("다른 쪽이 잡은 티켓이 {}개 있다: {}. 그쪽이 놓거나 끝낸 뒤에 바꾼다", several.len(), shown.join(", "))))
        }
    }
}

/// 새 번호가 지금이나 지난 번호와 겹치면 거절한다. 함께 옮겨 가는 번호와 그 티켓 자신의 지난 번호는 겹치지 않는다.
fn refuse_taken_numbers(ids: &IdMap, scanned: &[ScannedTicket]) -> Result<(), PmError> {
    let moving: BTreeSet<&str> = ids.iter().map(|(old, _)| old.as_str()).collect();
    let mut taken = HashMap::new();
    for ticket in scanned {
        if !moving.contains(ticket.ticket.id.as_str()) {
            taken.insert(number_key(&ticket.ticket.id)?, ticket);
        }
    }
    let mut former = HashMap::new();
    for ticket in scanned {
        for name in &ticket.ticket.formerly {
            former.entry(number_key(name)?).or_insert_with(Vec::new).push(ticket);
        }
    }
    let mut problems = Vec::new();
    for (old, new) in ids {
        let key = number_key(new)?;
        if let Some(ticket) = taken.get(&key) {
            problems.push(format!("{} 는 이미 있다", ticket.ticket.id));
        } else if let Some(ticket) = former.get(&key).and_then(|tickets| tickets.iter().find(|ticket| ticket.ticket.id != *old)) {
            // 지금 다른 티켓의 번호였다면 그 티켓도 함께 옮겨 가는 중이다(맞바꿈).
            if !moving.iter().any(|id| number_key(id).is_ok_and(|id| id == key)) {
                problems.push(format!("{new} 는 {} 의 지난 번호라 쓸 수 없다", ticket.ticket.id));
            }
        }
    }
    if problems.is_empty() {
        return Ok(());
    }
    let more = if problems.len() > SHOWN_PAIRS { format!("\n겹친 번호 {}개 가운데 앞의 {SHOWN_PAIRS}개다", problems.len()) } else { String::new() };
    Err(refused(problems.into_iter().take(SHOWN_PAIRS).collect::<Vec<_>>().join("\n") + &more))
}

/// 새 이름의 자리에 계획 밖의 무엇이 있으면 거절한다. 대소문자만 바꾼 이름은 옛 파일 자신이라 걸리지 않는다.
pub(crate) fn refuse_occupied(home: &Home, moves: &[(PathBuf, PathBuf)]) -> Result<(), PmError> {
    let planned: BTreeSet<&PathBuf> = moves.iter().map(|(from, _)| from).collect();
    let identity = |path: &Path| file_identity_nofollow(path).map_err(|error| io_error(error, path));
    for (from, to) in moves.iter().filter(|(_, to)| !planned.contains(to)) {
        match std::fs::symlink_metadata(to) {
            Err(error) if is_absent(&error) => {}
            Err(error) => return Err(io_error(error, to)),
            Ok(_) if identity(from)? == identity(to)? => {}
            Ok(_) => {
                let shown = rel_to_repo(home, to).replace('\\', "/");
                return Err(refused(format!("{shown} 가 이미 있다. 티켓이 없는 폴더면 옮기거나 지운 뒤 다시 부른다")));
            }
        }
    }
    Ok(())
}

/// 확장자를 뺀 티켓 파일의 이름.
fn stem(ticket: &ScannedTicket) -> String {
    ticket.path.file_stem().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

/// 파일 이름의 머리에 적힌 번호. 머리말의 번호와 다르면 이름만으로 읽은 것이다.
fn written_id(ticket: &ScannedTicket) -> String {
    ticket_id_in_name(&format!("{}.md", stem(ticket)), |id| id == ticket.ticket.id).unwrap_or_default()
}

/// 번호를 바꿔도 그대로인 것으로 가리킨 티켓. 만든 때와, 파일 이름에서 번호를 뺀 나머지다.
fn lasting(ticket: &ScannedTicket) -> String {
    let name = stem(ticket);
    format!("{} {}", ticket.ticket.created, &name[written_id(ticket).len()..])
}

/// 새 번호가 이 묶음의 옛 번호이기도 한가(밀기, 맞바꾸기).
fn overlaps(ids: &IdMap) -> bool {
    ids.iter().any(|(_, new)| ids.iter().any(|(old, _)| old == new))
}

/// 공유 기록이 적은 대로 이미 바뀌었는가.
enum Shared {
    NotYet,
    /// 이 PC 의 기록은 맞추어야 할 수 있다. 값은 맞춘 뒤 `numbers` 에 적을 것이다.
    Moved(Vec<(String, String)>),
    /// 이 PC 도 따라갔다.
    Followed,
}

/// 끊긴 뒤 다시 부른 경우와, 다른 PC 가 바꾼 것을 이 PC 에서 맞추는 경우를 가른다. 밀거나 맞바꾼 번호는 글만 보고는 옛것인지 새것인지 알 수
/// 없어 대여 기록의 `numbers` 를 본다. 이 PC 도 따라간 맞바꾸기를 다시 부르면 되돌리는 것이다.
fn shared(records: &Records, scanned: &[ScannedTicket], ids: &IdMap) -> Shared {
    let find = |id: &str| scanned.iter().find(|ticket| ticket.ticket.id == id);
    let moved: Option<Vec<&ScannedTicket>> = ids.iter().map(|(old, new)| find(new).filter(|ticket| ticket.ticket.formerly.contains(old))).collect();
    let live = ids.iter().filter(|(old, _)| find(old).is_some()).count();
    match moved.filter(|moved| !moved.is_empty()) {
        None => Shared::NotYet,
        Some(_) if !overlaps(ids) => if live == 0 { Shared::Moved(Vec::new()) } else { Shared::NotYet },
        Some(moved) => {
            let numbers: Vec<(String, String)> = ids.iter().zip(moved).map(|((_, new), ticket)| (new.clone(), lasting(ticket))).collect();
            match (numbers.iter().all(|number| records.numbers.contains(number)), live == ids.len()) {
                (false, _) => Shared::Moved(numbers),
                (true, false) => Shared::Followed,
                (true, true) => Shared::NotYet,
            }
        }
    }
}

/// 공유 기록이 이미 이렇게 바뀌어, 부르면 이 PC 의 기록만 맞추는가.
pub fn already_moved(ctx: &Ctx, scanned: &[ScannedTicket], ids: &IdMap) -> Result<bool, PmError> {
    Ok(!matches!(shared(&records_now(ctx)?, scanned, ids), Shared::NotYet))
}

fn plan_numbers(ctx: &Ctx, change: &Renumber, edits: &mut Edits) -> Result<Summary, PmError> {
    let home = &ctx.home;
    let ids = &change.ids;
    let scanned = prefix_scan(home, ctx.out, "이름 바꾸기")?;
    let mut by_id: HashMap<&str, Vec<&ScannedTicket>> = HashMap::new();
    for ticket in &scanned {
        by_id.entry(&ticket.ticket.id).or_default().push(ticket);
    }
    let one = |id: &str| by_id.get(id).map(Vec::as_slice).unwrap_or_default();
    let records = records_now(ctx)?;
    let mut summary = Summary { changes: if ids.is_empty() { prefix_pairs(&change.prefixes) } else { ids.clone() }, approval: change.approval.clone(), ..Summary::default() };
    let was = |prefix: &String| scanned.iter().flat_map(|ticket| &ticket.ticket.formerly).any(|id| fold_key(ticket_prefix(id).as_deref()) == fold_key(Some(prefix)));
    summary.again = change.approval.as_ref().is_some_and(was);
    summary.blocked.clone_from(&change.blocked);
    summary.rest.clone_from(&change.rest);
    summary.said.clone_from(&change.notes);
    summary.record = prefix_record(home, &records, &scanned, &change.prefixes)?;
    if change.is_empty() {
        return Ok(summary);
    }
    let documents = home_documents(ctx)?;
    summary.ignored = Edits::in_repo(&home.root).ignored(ctx.git, &documents)?;
    let mut here = Here { ids: ids.clone(), prefixes: change.prefixes.clone(), ..Here::default() };
    here.docs = summary.ignored.iter().map(|path| rel_to_repo(home, path).replace('\\', "/")).collect();
    match shared(&records, &scanned, ids) {
        Shared::NotYet => {}
        Shared::Followed => {
            summary.already = Some(false);
            return Ok(summary);
        }
        Shared::Moved(numbers) => {
            here.numbers = numbers;
            for (old, new) in ids {
                here.stems.extend(one(new).iter().filter_map(|ticket| Some((old.clone(), format!("{old}{}", stem(ticket).strip_prefix(new)?)))));
            }
            let local = !here_files(home, &here)?.is_empty();
            summary.already = Some(local);
            if local {
                edits.rename_here(shown_pairs(ids, SAID_PAIRS), here);
            }
            return Ok(summary);
        }
    }
    let mut tickets = Vec::new();
    for (old, _) in ids {
        match one(old) {
            [ticket] => tickets.push(*ticket),
            [] => return Err(refused(format!("{old} 를 찾지 못했다"))),
            several => {
                let shown: Vec<String> = several.iter().map(|ticket| rel_to_repo(home, &ticket.path)).collect();
                return Err(refused(format!("{old} 의 파일이 둘 이상이다: {}. 하나만 남긴 뒤 다시 부른다", shown.join(", "))));
            }
        }
    }
    refuse_held_by_others(ctx, &records, &tickets)?;
    refuse_taken_numbers(ids, &scanned)?;
    let mut moves: Vec<(PathBuf, PathBuf)> = Vec::new();
    // 지난 번호 하나는 그 번호를 마지막에 쓴 티켓에만 남긴다. 이번에 비는 번호를 앞서 가졌던 티켓에서는 뺀다.
    let left_behind = |ticket: &ScannedTicket| -> Vec<String> { ticket.ticket.formerly.iter().filter(|id| !ids.iter().any(|(old, _)| old == *id)).cloned().collect() };
    let mut former: HashMap<&Path, Vec<String>> = scanned.iter().map(|ticket| (ticket, left_behind(ticket))).filter(|(ticket, left)| *left != ticket.ticket.formerly).map(|(ticket, left)| (ticket.path.as_path(), left)).collect();
    for (ticket, (old, new)) in tickets.iter().zip(ids) {
        let name = stem(ticket);
        let to = ticket.path.with_file_name(format!("{new}{}.md", &name[written_id(ticket).len()..]));
        here.stems.push((old.clone(), name));
        former.insert(&ticket.path, with_former(&left_behind(ticket), old, new));
        moves.push((ticket.path.clone(), to));
        for (from, to) in [
            (rounds_dir(home, old)?, rounds_dir(home, new)?),
            (cluster_record_path(home, old), cluster_record_path(home, new)),
        ] {
            if crate::fs::exists(&from).map_err(fs_error)? {
                summary.rounds += usize::from(is_dir(&from).map_err(fs_error)?);
                moves.push((from, to));
            }
        }
    }
    if overlaps(ids) {
        here.numbers = tickets.iter().zip(ids).map(|(ticket, (_, new))| (new.clone(), lasting(ticket))).collect();
    }
    refuse_occupied(home, &moves)?;
    here_files(home, &here)?;
    summary.stems.clone_from(&here.stems);
    // 폴더의 이름 바꾸기를 파일마다의 이름 바꾸기로 편다.
    let mut moved: BTreeMap<PathBuf, PathBuf> = BTreeMap::new();
    for (from, to) in moves {
        if is_dir(&from).map_err(fs_error)? {
            for file in files_under(&from)? {
                let target = to.join(file.strip_prefix(&from).expect("그 폴더 아래의 파일이다"));
                moved.insert(file, target);
            }
        } else {
            moved.insert(from, to);
        }
    }
    let words = here.words();
    let shipped = shipped(home)?;
    let areas = areas_file(home)?;
    let mut targets: BTreeSet<PathBuf> = files_under(&tickets_dir(home))?.into_iter().filter(|path| has_markdown_name(path)).collect();
    targets.retain(|path| !shipped.iter().any(|entry| path.starts_with(entry)));
    targets.extend(moved.keys().cloned());
    targets.extend(Some(areas).filter(|path| path.exists()));
    let mut written = Vec::new();
    for path in targets {
        let to = moved.get(&path);
        if !has_markdown_name(&path) {
            written.push((to.cloned().expect("옮기는 파일이다"), edits.read(&path)?.unwrap_or_default()));
            continue;
        }
        let text = document_text(edits, &path)?;
        let mut places = Places::default();
        let mut new = words.document(&text, &mut places);
        if let Some(names) = former.get(path.as_path()) {
            new = set_former(&new, names);
            places.changed += usize::from(to.is_none());
        }
        count(&mut summary.left, &places);
        if to.is_none() && places.changed == 0 {
            continue;
        }
        if to.is_none() {
            match cluster_member_record(home, &path) {
                Some(cluster) => summary.clusters.push(cluster),
                None => {
                    summary.places += places.changed;
                    summary.files += 1;
                }
            }
        }
        written.push((to.cloned().unwrap_or(path), new.into_bytes()));
    }
    // 번호를 맞바꾸면 한 파일의 새 자리가 다른 파일의 옛 자리다. 모두 읽은 뒤에 지우고, 지운 뒤에 쓴다.
    for from in moved.keys() {
        edits.remove(from)?;
    }
    for (path, bytes) in written {
        edits.write(&path, bytes)?;
    }
    rename_prefix_cells(edits, home, &change.prefixes)?;
    summary.tickets = tickets.len();
    summary.sessions = sessions_with(&records, |_, work| work.ticket.as_deref().is_some_and(|ticket| words.id(ticket).is_some()));
    summary.editing = being_edited(ctx, Place::Board, edits)?;
    summary.kept.push(KEPT_COMMITS.to_string());
    edits.rename_here(shown_pairs(&summary.changes, SAID_PAIRS), here);
    if !ids.is_empty() && has_remote(ctx)? {
        summary.kept.push("다른 PC 의 .local. 그 PC 에 이 번호로 일하는 세션이 있으면 같은 명령을 한 번 부른다".to_string());
    }
    Ok(summary)
}

/// 커밋 글의 본문에 적는 프리픽스의 줄의 머리. `prefix pay=order` 는 거꾸로 할 수 있는 것이고, `prefix pay` 는 어느 칸이 그것이었는지 되돌릴 때
/// 알 수 없는 것이다(비웠거나, 받는 프리픽스를 이미 쓰고 있었다).
pub(crate) const PREFIX_HEAD: &str = "prefix ";

/// 등록부나 이 PC 의 task 에서 칸이 바뀌는 프리픽스의 줄.
fn prefix_record(home: &Home, records: &Records, scanned: &[ScannedTicket], prefixes: &[(String, Option<String>)]) -> Result<Vec<String>, PmError> {
    let mut cells: BTreeSet<Option<String>> = registered_prefixes(home)?.iter().map(|prefix| fold_key(Some(prefix))).collect();
    cells.extend(records.tasks.iter().map(|task| fold_key(task.prefix.as_deref())));
    let used = |prefix: &str| cells.contains(&fold_key(Some(prefix))) || scanned.iter().any(|ticket| fold_key(ticket.ticket.prefix.as_deref()) == fold_key(Some(prefix)));
    let line = |(old, new): &(String, Option<String>)| match new {
        Some(new) if fold_key(Some(new)) == fold_key(Some(old)) || !used(new) => format!("{PREFIX_HEAD}{old}={new}"),
        _ => format!("{PREFIX_HEAD}{old}"),
    };
    Ok(prefixes.iter().filter(|(old, _)| cells.contains(&fold_key(Some(old)))).map(line).collect())
}

/// 티켓 없이 프리픽스 칸만 바꿀 때 보이는 짝.
fn prefix_pairs(prefixes: &[(String, Option<String>)]) -> Vec<(String, String)> {
    prefixes.iter().map(|(old, new)| (old.clone(), new.clone().unwrap_or_else(|| NO_PREFIX_LABEL.to_string()))).collect()
}

fn rounds_dir(home: &Home, id: &str) -> Result<PathBuf, PmError> {
    rounds_dir_for_ticket(id, &tickets_dir(home)).map_err(|error| EngineError::new("RoundsError", error.0).into())
}

/// 사람이 지은 묶음의 기록이면 그 이름.
fn cluster_member_record(home: &Home, path: &Path) -> Option<String> {
    path.starts_with(clusters_dir(home)).then(|| path.file_stem().map(|name| name.to_string_lossy().into_owned())).flatten()
}

fn count(sum: &mut Places, places: &Places) {
    sum.kept += places.kept;
    for sample in &places.samples {
        if sum.samples.len() < SAID_PAIRS && !sum.samples.contains(sample) {
            sum.samples.push(sample.clone());
        }
    }
}

fn plan_numbers_home(ctx: &Ctx, change: &Renumber, board: &Summary, edits: &mut Edits) -> Result<Summary, PmError> {
    let words = Words::new(&change.ids, &board.stems);
    let mut part = Summary::default();
    for path in home_documents(ctx)? {
        let text = document_text(edits, &path)?;
        let mut places = Places::default();
        let new = words.document(&text, &mut places);
        count(&mut part.left, &places);
        if places.changed == 0 {
            continue;
        }
        part.places += places.changed;
        part.files += 1;
        if !board.ignored.contains(&path) {
            edits.write(&path, new.into_bytes())?;
        }
    }
    part.editing = being_edited(ctx, Place::Home, edits)?;
    Ok(part)
}

fn has_remote(ctx: &Ctx) -> Result<bool, PmError> {
    Ok(!ctx.git.run(&ctx.home.board_root, &["remote"], &[], Some(BOARD_GIT_TIMEOUT)).map_err(EngineError::from)?.stdout.trim().is_empty())
}

// ── task ────────────────────────────────────────────────────────────────────

fn plan_task(ctx: &Ctx, old: &str, new: &str, edits: &mut Edits) -> Result<Summary, PmError> {
    let home = &ctx.home;
    let records = records_now(ctx)?;
    let mut summary = Summary { changes: vec![(old.to_string(), new.to_string())], ..Summary::default() };
    let here = Here { task: Some((old.to_string(), new.to_string())), ..Here::default() };
    if !records.tasks.iter().any(|task| task.name == old) {
        let now = records.task_now(old);
        if now == old {
            let known: Vec<&str> = records.tasks.iter().map(|task| task.name.as_str()).collect();
            return Err(refused(format!("task {old} 이 없다. 있는 task: {}", list_or_none(&known))));
        }
        if now != new {
            return Err(refused(format!("{old} 은 {now} 로 바뀌었다. 다시 부른다: `pm config task rename {} {}`", shlex_quote(now), shlex_quote(new))));
        }
        let local = !here_files(home, &here)?.is_empty();
        summary.already = Some(local);
        if local {
            edits.rename_here(shown_pairs(&summary.changes, SAID_PAIRS), here);
        }
        return Ok(summary);
    }
    let repos: Vec<String> = registered_repo_names(home)?.into_iter().collect();
    validate_task_name(new, &repos, Os::CURRENT).map_err(|error| refused(error))?;
    if old == new || records.tasks.iter().any(|task| task.name == new) {
        return Err(refused(format!("task {new} 이 이미 있다")));
    }
    if let Some(task) = records.task_formerly(new).filter(|task| task.name != old) {
        return Err(refused(format!("{new} 은 task {} 의 지난 이름이라 쓸 수 없다", task.name)));
    }
    let archives = task_archive_candidates(home, new)?;
    if let Some(archive) = archives.first() {
        return Err(refused(format!("{new} 은 끝낸 task 의 이름이다: {}", rel_to_repo(home, archive))));
    }
    refuse_occupied(home, &[(task_dir(home, old), task_dir(home, new))].into_iter().filter(|(from, _)| from.exists()).collect::<Vec<_>>())?;
    here_files(home, &here)?;
    let me = user_name(home, ctx.git, None)?;
    for status in ACTIVE_STATUS_DIRS {
        for path in sorted_glob(&tickets_dir(home).join(status), "T-*.md")? {
            let text = document_text(edits, &path)?;
            if let Some(moved) = moved_claims(&text, old, new, me.as_deref()) {
                edits.write(&path, moved.into_bytes())?;
                summary.tickets += 1;
            }
        }
    }
    let rows = records.sessions.iter().filter(|row| row.task == old);
    summary.sessions = rows.map(|row| Affected { name: row.name.clone(), work: row.work.iter().map(|work| work.target().to_string()).collect() }).collect();
    summary.editing = being_edited(ctx, Place::Board, edits)?;
    summary.kept = vec![format!("지난 커밋의 글, 지난 log 의 (task:{old}), 끝난 티켓에 적힌 이름. 앞으로도 같은 task 로 찾는다"), KEPT_SCREEN.to_string()];
    if has_remote(ctx)? {
        summary.kept.push("다른 PC 의 task 기록. 그 PC 에서도 이 task 를 열면 같은 명령을 한 번 부른다".to_string());
    }
    edits.rename_here(shown_pairs(&summary.changes, SAID_PAIRS), here);
    Ok(summary)
}

fn list_or_none(items: &[&str]) -> String {
    if items.is_empty() { "없음".to_string() } else { items.join(", ") }
}

// ── 모듈과 세션 ─────────────────────────────────────────────────────────────

/// 링크에 적는 경로(`domain/` 부터).
fn page_link(path: &str) -> &str {
    path.find("domain/").map_or(path, |at| &path[at..])
}

/// 모듈 문서를 새 이름으로 옮기고 그 이름을 적은 곳을 고친다.
fn plan_module(ctx: &Ctx, old: &str, new: &str, edits: &mut Edits) -> Result<Summary, PmError> {
    let home = &ctx.home;
    let found = module_docs(home)?;
    let mut summary = Summary { changes: vec![(old.to_string(), new.to_string())], ..Summary::default() };
    let moved_doc = |path: &str| format!("{}/{new}.md", path.rsplit_once('/').map_or("", |(folder, _)| folder));
    let old_doc = |path: &str| format!("{}/{old}.md", path.rsplit_once('/').map_or("", |(folder, _)| folder));
    let Some(doc) = found.docs.iter().find(|doc| doc.name == old) else {
        if let Some(problem) = found.unread.iter().find(|problem| page_name(&problem.path) == old) {
            return Err(refused(format!("모듈 문서를 읽을 수 없다. {problem}")));
        }
        let Some(doc) = found.docs.iter().find(|doc| doc.formerly.iter().any(|name| name == old)) else {
            let known: Vec<&str> = found.docs.iter().map(|doc| doc.name.as_str()).collect();
            return Err(refused(format!("모듈 {old} 이 없다. 있는 모듈: {}", list_or_none(&known))));
        };
        if doc.name != new {
            return Err(refused(format!("모듈 {old} 은 {} 로 바뀌었다. 다시 부른다: `pm session rename developer-{} developer-{new}`", doc.name, doc.name)));
        }
        let here = Here { module: Some([(old.to_string(), new.to_string()), (old_doc(&doc.path), doc.path.clone())]), ..Here::default() };
        let local = !here_files(home, &here)?.is_empty();
        summary.already = Some(local || has_module_keys(home, old)?);
        if local {
            edits.rename_here(shown_pairs(&summary.changes, SAID_PAIRS), here);
        }
        return Ok(summary);
    };
    if let Some(taken) = found.docs.iter().find(|doc| doc.name == new) {
        return Err(refused(format!("모듈 {new} 의 문서가 이미 있다: {}", taken.path)));
    }
    if let Some(owner) = found.docs.iter().find(|other| other.name != old && other.formerly.iter().any(|name| name == new)) {
        return Err(refused(format!("{new} 은 모듈 {} 의 지난 이름이라 쓸 수 없다", owner.name)));
    }
    let records = records_now(ctx)?;
    for row in &records.sessions {
        if let Some(name) = moved_session(&row.name, old, new).filter(|name| records.named(&row.task, name).is_some()) {
            return Err(refused(format!("task {} 에 {name} 세션이 이미 있다. 끝낸 뒤에 다시 부른다: `pm session end {name} --task {}`", row.task, shlex_quote(&row.task))));
        }
    }
    let (from, to) = (absolute(home, &doc.path), absolute(home, &moved_doc(&doc.path)));
    refuse_occupied(home, &[(from.clone(), to.clone())])?;
    let here = Here { module: Some([(old.to_string(), new.to_string()), (doc.path.clone(), moved_doc(&doc.path))]), ..Here::default() };
    here_files(home, &here)?;
    let link = page_link(&doc.path);
    let needs: BTreeSet<PathBuf> = found.docs.iter().filter(|other| other.repo == doc.repo).map(|other| absolute(home, &other.path)).collect();
    let documents = home_documents(ctx)?;
    let ignored = Edits::in_repo(&home.root).ignored(ctx.git, &documents)?;
    let wiki = wiki_dir(home);
    for path in documents.iter().filter(|path| path.starts_with(&wiki) && !ignored.contains(path)) {
        let text = document_text(edits, path)?;
        let (mut moved, mut places) = module_links(&text, link, new, path.parent() == from.parent());
        if let Some(text) = needs.contains(path).then(|| moved_needs(&moved, old, new)).flatten() {
            moved = text;
            places += 1;
        }
        if *path == from {
            moved = set_former(&moved, &with_former(&doc.formerly, old, new));
            edits.remove(&from)?;
            edits.write(&to, moved.into_bytes())?;
        } else if places > 0 {
            edits.write(path, moved.into_bytes())?;
            summary.files += 1;
            summary.places += places;
        }
    }
    let mut linked: Vec<String> = Vec::new();
    let mut links = 0;
    for status in ACTIVE_STATUS_DIRS {
        for path in sorted_glob(&tickets_dir(home).join(status), "T-*.md")? {
            let Some(id) = canonical_ticket_id(&path)? else { continue };
            let rounds = files_under(&rounds_dir(home, &id)?)?.into_iter().filter(|path| has_markdown_name(path));
            let mut count = 0;
            for path in [path.clone()].into_iter().chain(rounds) {
                count += module_links(&document_text(&mut Edits::in_repo(&home.board_root), &path)?, link, new, false).1;
            }
            links += count;
            linked.extend((count > 0).then_some(id));
        }
    }
    let rows = records.sessions.iter().filter(|row| moved_session(&row.name, old, new).is_some() || row.work.iter().any(|work| work.module.as_deref() == Some(old)));
    summary.sessions = rows.map(|row| Affected { name: row.name.clone(), work: row.work.iter().map(|work| work.target().to_string()).collect() }).collect();
    summary.editing = being_edited(ctx, Place::Home, edits)?;
    summary.kept = vec!["지난 커밋의 글, 제출 기록에 적힌 이름".to_string(), "맡은 파일(covers). 폴더의 이름은 코드에서 바꾼다".to_string()];
    if links > 0 {
        summary.kept.push(format!("산 티켓에 적힌 문서 링크 {links}곳 ({})", linked.join(", ")));
    }
    summary.kept.push(KEPT_SCREEN.to_string());
    if has_remote(ctx)? {
        summary.kept.push("다른 PC 의 세션과 설정. 그 PC 가 다음에 일을 맡길 때 맞춘다".to_string());
    }
    edits.rename_here(shown_pairs(&summary.changes, SAID_PAIRS), here);
    Ok(summary)
}

/// 다른 PC 가 바꾼 모듈을 이 PC 의 세션 이름과 설정에 맞춘다. 설정을 쓰지 못한 채 끝난 이름 바꾸기도 여기서 마저 한다. 돌려주는 것은 알릴
/// 글이다.
pub fn follow_modules(ctx: &Ctx) -> Result<Vec<String>, PmError> {
    let home = &ctx.home;
    let found = module_docs(home)?;
    let mut told = Vec::new();
    for doc in &found.docs {
        for old in doc.formerly.iter().filter(|old| !found.docs.iter().any(|doc| doc.name == **old)) {
            let here = Here { module: Some([(old.clone(), doc.name.clone()), (doc.path.replace(&format!("/{}.md", doc.name), &format!("/{old}.md")), doc.path.clone())]), ..Here::default() };
            let records = records_now(ctx)?;
            let mut moved = records.clone();
            here.change_records(&mut moved);
            let keys = has_module_keys(home, old)?;
            if moved != records {
                edit_records(home, |records| {
                    here.change_records(records);
                    Ok(())
                })?;
            }
            if keys {
                told.extend(dropped_keys(move_module_keys(home, old, &doc.name)?));
            }
            if keys || moved != records {
                told.insert(0, format!("모듈 {old} 은 {} 로 바뀌었다. 이 PC 의 세션 이름과 설정을 맞췄다", doc.name));
            }
        }
    }
    Ok(told)
}

fn dropped_keys(keys: Vec<String>) -> impl Iterator<Item = String> {
    keys.into_iter().map(|key| format!("local.conf 에 {key} 가 이미 있어 옛 줄을 지웠다"))
}

fn page_name(path: &str) -> &str {
    path.rsplit('/').next().and_then(|name| name.strip_suffix(".md")).unwrap_or(path)
}

/// 세션 하나의 `#` 뒤. 프로젝트의 세션이면 `task` 는 빈 글이고, 전체 시험을 기다리는 모든 task 의 리뷰가 새 이름을 따라간다.
fn mark(records: &mut Records, task: &str, old: &str, new: &str) -> Result<Summary, PmError> {
    let mut summary = Summary { changes: vec![(old.to_string(), new.to_string())], ..Summary::default() };
    let formerly = |name: &str| records.sessions.iter().find(|row| row.task == task && row.formerly.iter().any(|old| old == name));
    let place = if task.is_empty() { "이 프로젝트".to_string() } else { format!("task {task}") };
    let Some(row) = records.named(task, old) else {
        return match formerly(old) {
            Some(row) if row.name == new => {
                summary.already = Some(false);
                Ok(summary)
            }
            Some(row) => Err(refused(format!("{old} 은 {} 로 바뀌었다. 다시 부른다: `pm session rename '{}' '{new}'`", row.name, row.name))),
            None => {
                let known: Vec<&str> = records.sessions_of(task).filter(|row| !row.is_previous()).map(|row| row.name.as_str()).collect();
                Err(refused(format!("{place} 에 {old} 세션이 없다. 있는 세션: {}", list_or_none(&known))))
            }
        };
    };
    let id = row.id;
    summary.sessions.push(Affected { name: old.to_string(), work: row.work.iter().map(|work| work.target().to_string()).collect() });
    if let Some(taken) = [new.to_string(), previous_name(new)].iter().find(|name| records.named(task, name).is_some()) {
        return Err(refused(format!("{place} 에 {taken} 세션이 이미 있다")));
    }
    if records.leases.iter().filter(|lease| task.is_empty() || lease.session == task).flat_map(|lease| &lease.waiting).any(|waiting| waiting.name == new) {
        return Err(refused(format!("{new} 에 맡길 리뷰가 전체 시험을 기다린다. 맡긴 뒤에 바꾸거나 먼저 거둔다: `pm session end {new} --force`")));
    }
    if let Some(row) = formerly(new).filter(|row| row.id != id) {
        return Err(refused(format!("{new} 은 {} 세션의 지난 이름이라 쓸 수 없다", row.name)));
    }
    let row = records.by_id_mut(id).expect("방금 찾은 행");
    row.formerly = with_former(&row.formerly, old, new);
    row.name = new.to_string();
    // 답하는 중인 앞 대화도 지금 이름의 것이다.
    if let Some(previous) = records.named_mut(task, &previous_name(old)) {
        previous.name = previous_name(new);
    }
    for lease in records.leases.iter_mut().filter(|lease| task.is_empty() || lease.session == task) {
        for waiting in lease.waiting.iter_mut().filter(|waiting| waiting.name == old) {
            waiting.name = new.to_string();
        }
    }
    summary.kept.push(format!("제출 기록에 적힌 이름, {KEPT_SCREEN}"));
    Ok(summary)
}

// ── 미리보기와 실행 ─────────────────────────────────────────────────────────

fn plan_board(ctx: &Ctx, change: &Change, edits: &mut Edits) -> Result<Summary, PmError> {
    match change {
        Change::Tickets(change) => plan_numbers(ctx, change, edits),
        Change::Task { old, new } => plan_task(ctx, old, new, edits),
        Change::Module { .. } | Change::Mark { .. } => unreachable!("board 의 몫이 없다"),
    }
}

fn plan_home(ctx: &Ctx, change: &Change, board: &Summary, edits: &mut Edits) -> Result<Summary, PmError> {
    match change {
        Change::Tickets(change) => plan_numbers_home(ctx, change, board, edits),
        Change::Module { old, new } => plan_module(ctx, old, new, edits),
        Change::Task { .. } | Change::Mark { .. } => unreachable!("PM 홈의 몫이 없다"),
    }
}

/// board 의 몫과 PM 홈의 몫을 합친다.
fn joined(mut board: Summary, home: Summary) -> Summary {
    board.places += home.places;
    board.files += home.files;
    board.editing.extend(home.editing);
    count(&mut board.left, &home.left);
    if board.left.kept > 0 {
        board.kept.insert(1.min(board.kept.len()), format!("다른 이름의 일부인 번호 {}곳. 예: {}", board.left.kept, board.left.samples.join(", ")));
    }
    board
}

/// 바꿀 것을 정하기만 한다. 네트워크와 잠금을 쓰지 않고 이 PC 가 받은 내용으로 본다. `Err` 는 까닭을 낸 뒤의 종료 코드다.
pub fn preview(ctx: &Ctx, request: &Request) -> Result<Result<Summary, Exit>, PmError> {
    Ok(match (request.decide)(ctx)? {
        Decided::Go(change) => Ok(look(ctx, &change)?),
        Decided::Nothing(why) => Ok(Summary::unchanged(why)),
        Decided::Stop(exit) => Err(exit),
    })
}

fn look(ctx: &Ctx, change: &Change) -> Result<Summary, PmError> {
    let mut home = Edits::in_repo(&ctx.home.root);
    Ok(match change {
        Change::Tickets(_) if board_git::enabled(&ctx.home, ctx.env)? => {
            let board = plan_board(ctx, change, &mut Edits::in_place(ctx, Place::Board)?)?;
            finish_preview(ctx, change, board, &mut home)?
        }
        Change::Tickets(_) => {
            let board = plan_board(ctx, change, &mut home)?;
            finish_preview(ctx, change, board, &mut home)?
        }
        Change::Task { .. } => plan_board(ctx, change, &mut Edits::in_place(ctx, Place::Board)?)?,
        Change::Module { .. } => plan_home(ctx, change, &Summary::default(), &mut home)?,
        Change::Mark { task, old, new } => mark(&mut records_now(ctx)?, task, old, new)?,
    })
}

fn finish_preview(ctx: &Ctx, change: &Change, board: Summary, edits: &mut Edits) -> Result<Summary, PmError> {
    if board.already.is_some() {
        return Ok(board);
    }
    let home = plan_home(ctx, change, &board, edits)?;
    Ok(joined(board, home))
}

/// 정하고, 쓰고, 올린다. 거절은 아무것도 바꾸지 않는다. 제출, 종결, 인계가 돌고 있으면 끝나기를 기다리고, 그동안 `interrupted` 면 종료 130 이다.
pub fn rename(ctx: &Ctx, request: &Request, interrupted: &dyn Fn() -> bool) -> Result<Result<Summary, Exit>, PmError> {
    loop {
        let mut said = Lines::default();
        let decided = hold_lines(ctx, &mut said, |ctx| (request.decide)(ctx));
        if !matches!(decided, Ok(Decided::Go(_))) {
            say_lines(ctx, said);
        }
        let slots = match decided? {
            Decided::Go(change) if change.is_blocked() => return Ok(Ok(look(ctx, &change)?)),
            Decided::Go(change) => slots_of(ctx, &change)?,
            Decided::Nothing(why) => return Ok(Ok(Summary::unchanged(why))),
            Decided::Stop(exit) => return Ok(Err(exit)),
        };
        let Some(_held) = hold_names(ctx, &slots, interrupted)? else { return Ok(Err(Exit::Interrupted)) };
        if let Some(said) = resume_rename(ctx, true)? {
            return Err(renamed_first(&said));
        }
        let mut said = Lines::default();
        let done = rename_held(ctx, request, &slots, &mut said).transpose();
        if let Some(done) = done {
            say_lines(ctx, said);
            return done;
        }
    }
}

/// 잠금을 쥔 뒤의 일. 기다리는 사이 바꿀 슬롯이 늘었으면 None 이다. 마지막으로 정하며 낸 줄은 `said` 에 모은다.
fn rename_held(ctx: &Ctx, request: &Request, slots: &Slots, said: &mut Lines) -> Result<Option<Result<Summary, Exit>>, PmError> {
    let more = Cell::new(false);
    let decide = |ctx: &Ctx| -> Result<Decided, PmError> {
        let decided = (request.decide)(ctx)?;
        if let Decided::Go(change) = &decided {
            if !slots_of(ctx, change)?.is_subset(slots) {
                more.set(true);
                return Ok(Decided::Stop(Exit::Rejected));
            }
        }
        Ok(decided)
    };
    let first = hold_lines(ctx, said, &decide)?;
    let result = match &first {
        Decided::Stop(exit) => Err(*exit),
        Decided::Nothing(why) => Ok(Summary::unchanged(why.clone())),
        Decided::Go(change) if change.is_blocked() => Ok(look(ctx, change)?),
        Decided::Go(Change::Mark { task, old, new }) => Ok(edit_records(&ctx.home, |records| mark(records, task, old, new))?),
        Decided::Go(Change::Task { old, new }) => recorded(push_record(ctx, Place::Board, &mut |edits| {
            let done = plan_task(ctx, old, new, edits)?;
            Ok(Planned::Go { message: message(&done.changes), done })
        })?),
        Decided::Go(Change::Module { old, new }) => recorded(push_record(ctx, Place::Home, &mut |edits| {
            let done = plan_module(ctx, old, new, edits)?;
            Ok(Planned::Go { message: message(&done.changes), done })
        })?)
        .map(|mut summary| {
            match move_module_keys(&ctx.home, old, new) {
                Ok(dropped) => summary.notes.extend(dropped_keys(dropped)),
                Err(error) => summary.notes.push(format!("local.conf 를 고치지 못했다: {}. 다음에 일을 맡길 때 맞춘다", reason(&error))),
            }
            summary
        }),
        Decided::Go(Change::Tickets(_)) => {
            let mut home_part = Summary::default();
            let mut change = Renumber::default();
            let mut stopped = None;
            let mut board_plan = |edits: &mut Edits| {
                match hold_lines(ctx, said, &decide)? {
                    Decided::Go(Change::Tickets(now)) => change = now,
                    Decided::Go(_) => unreachable!("같은 명령은 같은 것을 바꾼다"),
                    Decided::Nothing(why) => {
                        stopped = Some(Summary::unchanged(why));
                        return Ok(Planned::Stop(Exit::Success));
                    }
                    Decided::Stop(exit) => return Ok(Planned::Stop(exit)),
                }
                let done = plan_numbers(ctx, &change, edits)?;
                if done.is_blocked() {
                    stopped = Some(done);
                    return Ok(Planned::Stop(Exit::Rejected));
                }
                let body = if done.record.is_empty() { String::new() } else { format!("\n\n{}", done.record.join("\n")) };
                Ok(Planned::Go { message: message(&done.changes) + &body, done: (change.clone(), done) })
            };
            let pushed = push_board_and_home(ctx, &mut board_plan, &mut |(change, board), edits| {
                home_part = if board.already.is_some() { Summary::default() } else { plan_numbers_home(ctx, change, board, edits)? };
                Ok(())
            })?;
            pushed.map(|pushed| {
                let Recorded { done: (change, board), commit, pushed, note } = pushed;
                let mut done = joined(board, home_part);
                done.commit = commit.as_deref().filter(|_| !change.ids.is_empty()).map(|commit| short(commit).to_string());
                Recorded { done, commit, pushed, note }
            })
            .map(with_note)
            .or_else(|exit| stopped.ok_or(exit))
        }
    };
    Ok((!more.get()).then_some(result))
}

fn message(changes: &[(String, String)]) -> String {
    format!("이름 바꾸기 {}", shown_pairs(changes, SAID_PAIRS)).trim_end().to_string()
}

fn recorded(pushed: Result<Recorded<Summary>, Exit>) -> Result<Summary, Exit> {
    pushed.map(with_note)
}

fn with_note(recorded: Recorded<Summary>) -> Summary {
    let mut summary = recorded.done;
    summary.notes.extend(Some(recorded.note.trim().to_string()).filter(|note| !note.is_empty()));
    summary
}

// ── 도는 제출, 종결, 인계와의 차례 ──────────────────────────────────────────

/// 이름 잠금을 쥘 슬롯. None 은 슬롯이 없는 일(설계, 조사, 문서의 제출과 board 나 task 를 고치는 명령)이다.
pub type Slots = BTreeSet<Option<String>>;

/// 다시 보는 간격.
const NAMES_POLL: Duration = Duration::from_millis(200);

/// 이 이름 바꾸기가 기다려야 하는 슬롯.
fn slots_of(ctx: &Ctx, change: &Change) -> Result<Slots, PmError> {
    let home = &ctx.home;
    let records = records_now(ctx)?;
    // board 와 task 를 고치는 명령이 함께 쥐는 잠금은 언제나 쥔다.
    let mut slots = Slots::from([None]);
    let mut works = |pick: &dyn Fn(&SessionRow, &Work) -> bool| {
        slots.extend(records.sessions.iter().flat_map(|row| row.work.iter().filter(move |work| pick(row, work))).map(|work| work.slot.clone()));
    };
    match change {
        Change::Tickets(change) => {
            let words = Words::new(&change.ids, &[]);
            let changes = |id: &str| words.id(id).is_some();
            works(&|_, work| [&work.ticket, &work.cluster].into_iter().flatten().any(|id| changes(id)));
            let (quiet, _) = Out::capture();
            let clusters = all_clusters(home, &quiet)?;
            let renamed = clusters.iter().filter(|cluster| cluster_tickets(cluster).iter().any(|id| changes(id)));
            let branches: BTreeSet<&str> = renamed.filter_map(|cluster| cluster.get(BRANCH_KEY)?.as_str()).map(str::trim).filter(|branch| !branch.is_empty()).collect();
            for lease in records.leases.iter().filter(|lease| lease.state == LEASE_STATE_LEASED && !branches.is_empty()) {
                let tree = slot_path(home, &lease.slot);
                if is_dir(&tree).map_err(fs_error)? && current_branch(ctx.git, &tree).map_err(EngineError::from)?.is_some_and(|branch| branches.contains(branch.as_str())) {
                    slots.insert(Some(lease.slot.clone()));
                }
            }
        }
        Change::Task { old, .. } => {
            works(&|row, _| row.task == *old);
            slots.extend(records.leases.iter().filter(|lease| lease.session == *old).map(|lease| Some(lease.slot.clone())));
        }
        Change::Module { old, new } => {
            works(&|row, work| moved_session(&row.name, old, new).is_some() || work.module.as_ref() == Some(old) || work.doc.as_deref().is_some_and(|doc| page_name(doc) == old));
        }
        Change::Mark { task, old, .. } => works(&|row, _| row.task == *task && row.name == *old),
    }
    Ok(slots)
}

/// 맡기기의 잠금과 이 슬롯들의 이름 잠금을 혼자 쥔다. 하나라도 바쁘면 쥔 것을 모두 놓고 다시 해서, 서로 물리지 않는다. None 은 Ctrl+C 다.
fn hold_names(ctx: &Ctx, slots: &Slots, interrupted: &dyn Fn() -> bool) -> Result<Option<Vec<HeldLock>>, PmError> {
    let mut told = false;
    loop {
        if interrupted() {
            return Ok(None);
        }
        let mut held = Vec::new();
        let mut busy = None;
        let locks = [(assign_lock_file(&ctx.home), "일을 맡기는 명령이".to_string())].into_iter().chain(slots.iter().map(|slot| {
            let who = slot.as_ref().map_or("board 나 task 를 고치는 명령, 설계, 조사, 문서의 제출이".to_string(), |slot| format!("{slot} 의 제출이나 종결이"));
            (names_lock_file(&ctx.home, slot.as_deref()), who)
        }));
        for (path, who) in locks {
            match hold_now(&path, false).map_err(fs_error)? {
                Some(lock) => held.push(lock),
                None => {
                    busy = Some(who);
                    break;
                }
            }
        }
        let Some(who) = busy else { return Ok(Some(held)) };
        drop(held);
        if !told {
            ctx.out.err_line(&format!("{who} 끝나기를 기다린다"));
            told = true;
        }
        std::thread::sleep(NAMES_POLL);
    }
}

/// 제출, 종결, 인계가 시작할 때 함께 쥔다. 이름 바꾸기가 돌고 있으면 끝날 때까지 기다린다. None 은 Ctrl+C 다. 쥔 뒤 끊긴 이름 바꾸기가 남아
/// 있으면 잇고 그 글로 멈춘다. 이때 부른 쪽은 아직 아무것도 하지 않았다.
pub fn share_names(ctx: &Ctx, slots: &Slots, interrupted: &dyn Fn() -> bool) -> Result<Option<Vec<HeldLock>>, PmError> {
    let mut held = Vec::new();
    let mut told = false;
    for slot in slots {
        let path = names_lock_file(&ctx.home, slot.as_deref());
        loop {
            if let Some(lock) = hold_now(&path, true).map_err(fs_error)? {
                held.push(lock);
                break;
            }
            if interrupted() {
                return Ok(None);
            }
            if !told {
                ctx.out.err_line("이름을 바꾸는 명령이 끝나기를 기다린다");
                told = true;
            }
            std::thread::sleep(NAMES_POLL);
        }
    }
    match resume_rename(ctx, true)? {
        Some(said) => Err(renamed_first(&said)),
        None => Ok(Some(held)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempdir::TempDir;

    const TODO: &str = "{\"next_id\": 1, \"todos\": []}\n";

    #[cfg(unix)]
    fn folder(tmp: &TempDir) -> PathBuf {
        let folder = tmp.path().join("tasks").join("Shop");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(TODO_FILE), TODO).unwrap();
        std::fs::write(folder.join("notes.md"), "메모\n").unwrap();
        folder
    }

    /// 새 이름이 옛 폴더 자신인데 옮기지 못하면 안의 것을 그대로 두고 알린다. 끝에 `.` 을 붙인 경로는 옮기기가 거절된다.
    #[cfg(unix)]
    #[test]
    fn a_folder_that_is_itself_the_new_name_is_never_emptied() {
        let tmp = TempDir::new();
        let from = folder(&tmp);
        assert!(!move_folder(&from, &from.join(".")).unwrap());
        assert_eq!(std::fs::read_to_string(from.join(TODO_FILE)).unwrap(), TODO);
        assert_eq!(std::fs::read_to_string(from.join("notes.md")).unwrap(), "메모\n");
    }

    /// 다른 프로그램이 파일을 연 task 폴더. 대소문자만 바꾸면 아무것도 잃지 않고, 다른 이름이면 연 파일만 옛 자리에 남는다. 둘 다 알린다.
    #[cfg(windows)]
    #[test]
    fn a_task_folder_with_an_open_file_keeps_its_files() {
        use std::os::windows::fs::OpenOptionsExt;
        const READ_AND_WRITE: u32 = 0x1 | 0x2;
        for (new, left) in [("shop", "Shop"), ("coupon", "Shop")] {
            let tmp = TempDir::new();
            std::fs::create_dir_all(tmp.path().join(".project_manager")).unwrap();
            let home = crate::paths::home_at(tmp.path(), None, None).unwrap();
            let from = task_dir(&home, "Shop");
            std::fs::create_dir_all(&from).unwrap();
            std::fs::write(from.join(TODO_FILE), TODO).unwrap();
            std::fs::write(from.join("notes.md"), "메모\n").unwrap();
            // 지우기와 옮기기를 허락하지 않고 연다.
            let open = std::fs::OpenOptions::new().read(true).share_mode(READ_AND_WRITE).open(from.join("notes.md")).unwrap();
            let marker = record_marker_file(&home, true);
            std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
            let here = Here { task: Some(("Shop".to_string(), new.to_string())), ..Here::default() };
            let told = apply_here(&home, &marker, "이름", &here).unwrap();
            assert!(told.len() == 1 && told[0].contains("남은 파일을 옮기지 못했다"), "{new}: {told:?}");
            assert_eq!(std::fs::read_to_string(task_todo_file(&home, new)).unwrap(), TODO, "{new}");
            assert_eq!(std::fs::read_to_string(task_dir(&home, left).join("notes.md")).unwrap(), "메모\n", "{new}");
            drop(open);
            // 닫은 뒤 다시 부르면 마저 옮긴다.
            assert!(apply_here(&home, &marker, "이름", &here).unwrap().is_empty(), "{new}");
            assert_eq!(std::fs::read_to_string(task_dir(&home, new).join("notes.md")).unwrap(), "메모\n", "{new}");
            assert_eq!(std::fs::read_to_string(task_todo_file(&home, new)).unwrap(), TODO, "{new}");
        }
    }
}
