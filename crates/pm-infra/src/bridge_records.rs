//! 다리의 board 기록 올리기(`share_board_records`)와 클론 단계의 기록 항목(R9-03, B22·B26·B33) — v1.10 이 남긴 `.local` 기록의 옛 꼴을 v2 꼴로 바꾼다. v2.1.0 에서 다리와 함께 지운다.
//!
//! 항목마다 자기 옛 꼴이 없으면 아무것도 쓰지 않는다(새 홈과 두 번째 실행에서 바뀐 파일·백업·잠금 파일 0). 잠금 없이 먼저 읽어 바꿀 것이
//! 있을 때만 잠금을 쥐고 다시 읽어 바꾼다. 바꾸는 파일은 먼저 실행의 백업 뿌리에
//! 복사하고 원자 교체로 쓴다. 바꾸지 않는 줄·행·항목은 바이트 그대로다. 기록마다 그 기록 모듈의 잠금 안에서 읽고 쓰며 한 번에 잠금 하나만
//! 쥔다. 읽기·쓰기·백업 실패는 엔진 오류이고 앞 항목 결과는 남는다(다음 실행이 남은 것만 한다). 객체가 아닌 행과 이 항목들이 다루지
//! 않는 손상은 건드리지 않고 그 기록을 읽는 명령의 엔진 오류로 남긴다.

use crate::board_git;
use crate::bridge::CloneReport;
use crate::bridge_board::{carry_open_work, ready_ticket, Carried, Scope};
use crate::bridge_leftovers::{clear_v1_records, move_v1_documents};
use crate::clock::now_utc;
use crate::conf_store::load;
use crate::ctx::Ctx;
use crate::fs::{force_unlink, is_absent, is_dir, read_bytes, read_text, FsError};
use crate::install_files::{backup_before_inplace_edit, DestRoot};
use crate::paths::{areas_file, display, leases_file, task_todo_file, tasks_dir, tickets_dir};
use crate::pool_store::{read_records_raw, read_tasks, with_lease_lock, write_records_raw};
use crate::record_push::{changed_paths, has_unsent, push_record, unsent_paths, Edits, Place, Planned};
use crate::ticket_store::{canonical_ticket_id, sorted_glob, ticket_files};
use crate::task_store::{write_todo_doc_at, ENDED_DIR_NAME};
use pm_core::bridge_rules::v1_marked;
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::task_rules::todo_created_at;
use pm_pycompat::pyfmt::py_repr_str;
use pm_pycompat::pyjson::{loads, py_str_value, JValue};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// 대여 기록의 옛 칸(B22) — 대여 행과 task 행.
const OLD_LEASE_KEYS: [&str; 2] = ["branch", "pid"];
const OLD_TASK_KEYS: [&str; 4] = ["open", "pid", "todos", "session"];
/// 옛 시험 기록의 이름(B26). 작업공간 기록은 `regression-workspace-<64자 16진>.json` 이다.
const OLD_TEST_RECORDS: [&str; 2] = ["regression.json", "live-test.json"];
const WORKSPACE_REGRESSION_HEAD: &str = "regression-workspace-";
const WORKSPACE_REGRESSION_TAIL: &str = ".json";
const WORKSPACE_KEY_LENGTH: usize = 64;
const TODO_FILE_NAME: &str = "todo.json";

pub(crate) fn engine(error: impl Into<EngineError>) -> PmError {
    PmError::Engine(error.into())
}

/// 링크를 따라가지 않고 있는가.
pub(crate) fn exists(path: &Path) -> Result<bool, PmError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if is_absent(&error) => Ok(false),
        Err(error) => Err(engine(FsError::io(error, path))),
    }
}

/// 한 실행의 기록 항목이 함께 쓰는 것 — 고정한 홈 뿌리, 백업 뿌리, 다리 시각.
pub(crate) struct Run<'a> {
    pub ctx: &'a Ctx<'a>,
    pub root: DestRoot,
    pub backup_root: &'a str,
    at: String,
}

impl<'a> Run<'a> {
    pub(crate) fn open(ctx: &'a Ctx<'a>, backup_root: &'a str) -> Result<Run<'a>, PmError> {
        Ok(Run { ctx, root: DestRoot::pin(&ctx.home.root).map_err(engine)?, backup_root, at: now_utc(ctx.clock) })
    }

    /// 홈 뿌리 기준 `/` 경로. 홈 밖 자리는 엔진 오류(백업 자리를 홈 안에 둔다).
    pub(crate) fn rel(&self, path: &Path) -> Result<String, PmError> {
        let relative = path
            .strip_prefix(&self.ctx.home.root)
            .map_err(|_| engine(EngineError::new("실행 오류", format!("다리가 고칠 기록이 홈 밖에 있다: {}", display(path)))))?;
        Ok(relative.components().map(|part| part.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/"))
    }

    /// 바꾸기 전 백업 — 실제 백업 자리(홈 기준).
    pub(crate) fn backup(&self, path: &Path) -> Result<String, PmError> {
        let rel = self.rel(path)?;
        let written = backup_before_inplace_edit(&self.root, &[rel], Some(self.backup_root), &Default::default()).map_err(engine)?;
        Ok(written.into_iter().next().map(|(_, target)| target).unwrap_or_default())
    }
}

/// C6 뒤의 기록 항목 B22·B26·B33 과 옛 위임과 리뷰의 파일. `backup_root` 는 실행의 백업 뿌리(홈 기준), `v1` 은 이 PC 의 `local.conf` 가 아직 1.x 의
/// 것인가(사람도 쓸 수 있는 이름의 문서는 그때만 옮긴다).
pub(crate) fn clone_records(ctx: &Ctx, backup_root: &str, v1: bool, report: &mut CloneReport) -> Result<(), PmError> {
    let run = Run::open(ctx, backup_root)?;
    let tasks = lease_record(&run, report)?;
    old_test_records(&run, report)?;
    todo_created(&run, &tasks, report)?;
    if v1 {
        move_v1_documents(&run, &tasks, report)?;
    }
    clear_v1_records(&run, report)
}

// ── board 기록 올리기 ──

/// 1.11 이 초안을 두던 자리(`tickets/` 아래). git 에 넣지 않던 폴더라 그 PC 에만 있다.
const OLD_DRAFTS_DIR: &str = ".drafts";
const DRAFT_DIR: &str = "draft";
/// 1.11 이 board `.gitignore` 에 넣던 글.
const OLD_DRAFTS_IGNORE: &str = "# tickets/.drafts/ = 미충전 draft 티켓 — 설계상 board-git 미커밋(promote 가 open/ 으로 옮긴다).\n\
    # 선언하지 않으면 draft 가 untracked 로 남아 dirty-tree 관측이 매번 남은 미커밋 변경으로 오탐한다.\n\
    tickets/.drafts/\n";

/// 옛 초안 폴더의 티켓 파일(이름 차례). 폴더가 없으면 빈 목록.
pub(crate) fn old_drafts(home: &Home) -> Result<Vec<PathBuf>, PmError> {
    sorted_glob(&tickets_dir(home).join(OLD_DRAFTS_DIR), "T-*.md").map_err(engine)
}

/// 1.11 은 초안을 그 PC 에만 두었고, 올리지 못한 board 변경을 남겨 두기도 했다. 2.x 는 원격에 있는 티켓만 잡으므로 이전할 때 모두 올린다.
/// 열린 티켓과 돌려받은 라운드도 2.x 의 꼴로 함께 올린다. 이 홈이 처음 넘어오면(`first`) 모두, 다른 PC 가 이미 넘겼으면 이 PC 가 이번에 올리는 파일만
/// 고친다. 올린 뒤에 옛 초안 폴더를 비운다. 올릴 것이 없으면 원격에 가지 않는다. 올리지 못하면 아무것도 바뀌지 않는다.
pub(crate) fn share_board_records(ctx: &Ctx, first: bool) -> Result<Vec<String>, PmError> {
    let tickets = tickets_dir(&ctx.home);
    let split = board_git::enabled(&ctx.home, ctx.env)?;
    let drafts = old_drafts(&ctx.home)?;
    let old_folder = tickets.join(OLD_DRAFTS_DIR);
    // board 를 떼지 않은 홈은 사용자의 저장소라 기록 자리만 본다.
    let among = [tickets.clone(), areas_file(&ctx.home)?];
    let mut held = changed_paths(ctx, Place::Board, (!split).then_some(&among[..]))?;
    held.retain(|path| !path.starts_with(&old_folder));
    // 1.x 의 값이 남은 PC 가 아니면 쓰는 중인 2.x 의 라운드일 수 있어 초안 말고는 보지 않는다.
    let mut ours: BTreeSet<PathBuf> = BTreeSet::new();
    if !first && v1_marked(&load(&ctx.home.local_conf).map_err(engine)?.values) {
        ours.extend(held.iter().cloned());
        ours.extend(if split { unsent_paths(ctx, Place::Board)? } else { Vec::new() });
    }
    let scope = if first { Scope::All } else { Scope::Only(&ours) };
    let mut probe = Edits::in_repo(if split { &ctx.home.board_root } else { &ctx.home.root });
    let probed = carry_open_work(ctx, &mut probe, scope, &drafts)?;
    if !probed.changed() && drafts.is_empty() && held.is_empty() && !(split && has_unsent(ctx, Place::Board)?) {
        return Ok(probed.notices);
    }
    let mut shared: Vec<(PathBuf, Vec<u8>)> = Vec::new();
    let mut carried = Carried::default();
    let recorded = push_record(ctx, Place::Board, &mut |edits| {
        shared.clear();
        for path in &held {
            edits.include(path)?;
        }
        let mut taken: BTreeMap<String, &Path> = BTreeMap::new();
        for draft in &drafts {
            let name = draft.file_name().expect("폴더 안의 파일이다");
            let place = tickets.join(DRAFT_DIR).join(name);
            let bytes = read_bytes(draft).map_err(engine)?;
            let id = canonical_ticket_id(draft).map_err(engine)?.unwrap_or_else(|| name.to_string_lossy().into_owned());
            let mut others: Vec<PathBuf> = ticket_files(&ctx.home, &id).map_err(engine)?.into_iter().map(|(_, path)| path).filter(|path| *path != place).collect();
            others.extend(taken.insert(id.clone(), draft).map(Path::to_path_buf));
            let ready = ready_ticket(&bytes);
            if edits.read(&place)?.is_some_and(|there| there != bytes && there != ready) {
                others.push(place.clone());
            }
            if let Some(other) = others.first() {
                return Err(PmError::Reject(format!(
                    "[중단] 옛 초안과 번호가 같은 티켓이 있다: {}, {}. 옛 초안의 파일 이름과 `id:` 를 안 쓴 번호로 바꾼 뒤 다시 돌린다. 초안의 라운드 폴더({})와 묶음 기록({})의 번호도 함께 바꾼다",
                    display(draft),
                    display(other),
                    display(&crate::stores::rounds_dir(&tickets).join(&id)),
                    display(&crate::ticket_store::clusters_dir(&ctx.home))
                )));
            }
            edits.write(&place, ready)?;
            shared.push((place, bytes));
        }
        if split {
            let ignore = ctx.home.board_root.join(".gitignore");
            if let Some(text) = edits.read_text(&ignore)?.filter(|text| text.contains(OLD_DRAFTS_IGNORE)) {
                let rest = text.replace(OLD_DRAFTS_IGNORE, "");
                if rest.trim().is_empty() { edits.remove(&ignore)? } else { edits.write_text(&ignore, &rest)? }
            }
        }
        carried = carry_open_work(ctx, edits, scope, &drafts)?;
        Ok(Planned::Go { message: "1.x 기록 올리기".to_string(), done: () })
    })?
    .expect("멈추지 않는 plan 이다");
    let mut lines = Vec::new();
    for (draft, (place, bytes)) in drafts.iter().zip(&shared) {
        if read_bytes(draft).map_err(engine)? == *bytes {
            force_unlink(draft, true).map_err(engine)?;
        } else {
            // 올리는 동안 고친 글은 새 자리의 고치던 글이 된다.
            crate::fs::atomic_replace(draft, place).map_err(engine)?;
        }
        lines.push(format!("  [board] 초안을 {DRAFT_DIR}/ 로 옮겼다: {}{}", draft.file_name().unwrap_or_default().to_string_lossy(), recorded.note));
    }
    if !held.is_empty() {
        lines.push(format!("  [board] 올리지 않은 변경 {}개를 올렸다{}", held.len(), recorded.note));
    }
    if carried.changed() {
        lines.push(format!(
            "  [board] 열린 일을 2.x 로 이었다: 티켓과 묶음의 머리말 {}개, 돌려받은 라운드의 제출 기록 {}개{}",
            carried.headers, carried.rounds, recorded.note
        ));
    }
    lines.extend(carried.notices);
    if exists(&old_folder)? && std::fs::read_dir(&old_folder).map_err(|error| engine(FsError::io(error, &old_folder)))?.next().is_none() {
        std::fs::remove_dir(&old_folder).map_err(|error| engine(FsError::io(error, &old_folder)))?;
    }
    Ok(lines)
}

// ── B22 대여 기록 ──

/// 객체 행들(배열 칸이 아니면 빈 목록).
fn object_rows<'a>(top: &'a mut [(String, JValue)], key: &str) -> Vec<&'a mut Vec<(String, JValue)>> {
    let Some((_, JValue::Arr(rows))) = top.iter_mut().find(|(name, _)| name == key) else { return Vec::new() };
    rows.iter_mut().filter_map(|row| if let JValue::Obj(fields) = row { Some(fields) } else { None }).collect()
}

/// 옛 칸을 지웠으면 참.
fn drop_keys(fields: &mut Vec<(String, JValue)>, keys: &[&str]) -> bool {
    let before = fields.len();
    fields.retain(|(key, _)| !keys.contains(&key.as_str()));
    fields.len() != before
}

/// B22(옛 칸 지움). 등록 task 이름을 돌려준다(뒤 항목이 쓴다).
fn lease_record(run: &Run, report: &mut CloneReport) -> Result<Vec<String>, PmError> {
    let home = &run.ctx.home;
    if !exists(&leases_file(home))? {
        return Ok(Vec::new());
    }
    let mut probe = read_records_raw(home).map_err(EngineError::from).map_err(engine)?;
    if lease_changes(&mut probe).is_none() {
        return Ok(read_tasks(home).map_err(EngineError::from).map_err(engine)?.into_iter().map(|task| task.name).collect());
    }
    with_lease_lock(home, || {
        let mut top = read_records_raw(home).map_err(EngineError::from)?;
        if let Some((leases, tasks)) = lease_changes(&mut top) {
            let backup = run.backup(&leases_file(home))?;
            write_records_raw(home, &top)?;
            report.changed.push(format!("  [클론] 대여 기록 옛 칸 지움: 대여 {leases}행, task {tasks}행 (백업: {backup})"));
        }
        Ok(read_tasks(home).map_err(EngineError::from)?.into_iter().map(|task| task.name).collect())
    })
}

/// 옛 칸을 지운 대여 행 수와 task 행 수. 바꾼 것이 없으면 None.
fn lease_changes(top: &mut [(String, JValue)]) -> Option<(usize, usize)> {
    let leases = object_rows(top, "leases").into_iter().map(|fields| drop_keys(fields, &OLD_LEASE_KEYS)).filter(|dropped| *dropped).count();
    let tasks = object_rows(top, "tasks").into_iter().map(|fields| drop_keys(fields, &OLD_TASK_KEYS)).filter(|dropped| *dropped).count();
    (leases + tasks > 0).then_some((leases, tasks))
}

// ── B26 옛 시험 기록 ──

/// 1.x 가 쓰던 시험 기록의 이름인가.
fn is_old_test_record(name: &str) -> bool {
    let key = name.strip_prefix(WORKSPACE_REGRESSION_HEAD).and_then(|rest| rest.strip_suffix(WORKSPACE_REGRESSION_TAIL));
    let hex = |key: &str| key.len() == WORKSPACE_KEY_LENGTH && key.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase());
    OLD_TEST_RECORDS.contains(&name) || key.is_some_and(hex)
}

/// B26. 옛 시험 기록을 백업한 뒤 지운다. 새 기록은 시험을 돌리면 생긴다.
fn old_test_records(run: &Run, report: &mut CloneReport) -> Result<(), PmError> {
    let dir = &run.ctx.home.local_dir;
    if !is_dir(dir).map_err(engine)? {
        return Ok(());
    }
    let mut names: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(|error| engine(FsError::io(error, dir)))? {
        let name = entry.map_err(|error| engine(FsError::io(error, dir)))?.file_name();
        names.extend(name.to_str().filter(|name| is_old_test_record(name)).map(str::to_string));
    }
    names.sort();
    for name in names {
        let path = dir.join(&name);
        let backup = run.backup(&path)?;
        std::fs::remove_file(&path).map_err(|error| engine(FsError::io(error, &path)))?;
        report.changed.push(format!("  [클론] 옛 시험 기록 지움: {name} (백업: {backup}). 시험을 다시 돌리면 새 기록이 생긴다"));
    }
    Ok(())
}

// ── B33 할 일 등록 시각 ──

/// 할 일 문서의 등록 시각이 엔진 꼴이 아닌 행을 다리 시각으로 바꾼다. 바꾼 (id, 옛 값). 문서가 객체가 아니거나 `todos` 가 배열이 아니면 둔다.
fn fill_todo_created(doc: &mut JValue, at: &str) -> Vec<(String, String)> {
    let mut filled = Vec::new();
    let JValue::Obj(pairs) = doc else { return filled };
    let Some((_, JValue::Arr(todos))) = pairs.iter_mut().find(|(key, _)| key == "todos") else { return filled };
    for todo in todos.iter_mut() {
        let id = py_str_value(todo.get("id"));
        let JValue::Obj(fields) = todo else { continue };
        let Some((_, created)) = fields.iter_mut().find(|(key, _)| key == "created") else { continue };
        let JValue::Str(old) = created else { continue };
        if todo_created_at(old).is_none() {
            filled.push((id, old.clone()));
            *created = JValue::Str(at.to_string());
        }
    }
    filled
}

/// 할 일 문서와 바꾼 (id, 옛 값). 읽지 못하는 문서(없음·UTF-8 아님·JSON 아님)와 바꿀 행이 없는 문서는 None(읽는 쪽이 보고한다).
fn todo_changes(path: &Path, at: &str) -> Result<Option<(JValue, Vec<(String, String)>)>, PmError> {
    let text = match read_text(path) {
        Ok(text) => text,
        Err(FsError::Io { error, .. }) if is_absent(&error) => return Ok(None),
        Err(FsError::Decode(_)) => return Ok(None),
        Err(error) => return Err(engine(error)),
    };
    let Ok(mut doc) = loads(&text) else { return Ok(None) };
    let filled = fill_todo_created(&mut doc, at);
    Ok((!filled.is_empty()).then_some((doc, filled)))
}

/// 할 일 문서 하나.
fn todo_doc(run: &Run, label: &str, path: &Path, report: &mut CloneReport) -> Result<(), PmError> {
    let Some((doc, filled)) = todo_changes(path, &run.at)? else { return Ok(()) };
    run.backup(path)?;
    write_todo_doc_at(path, &doc)?;
    for (id, old) in filled {
        report.changed.push(format!("  [클론] 할 일 등록 시각 채움: {label} #{id} ({} → {})", py_repr_str(&old), run.at));
    }
    Ok(())
}

/// B33 — 등록 task(대여 기록 잠금 안)와 보관 task 의 할 일 문서.
fn todo_created(run: &Run, tasks: &[String], report: &mut CloneReport) -> Result<(), PmError> {
    let home = &run.ctx.home;
    for name in tasks {
        let path = task_todo_file(home, name);
        if todo_changes(&path, &run.at)?.is_some() {
            with_lease_lock(home, || todo_doc(run, name, &path, report))?;
        }
    }
    let ended = tasks_dir(home).join(ENDED_DIR_NAME);
    if !is_dir(&ended).map_err(engine)? {
        return Ok(());
    }
    let mut archives: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(&ended).map_err(|error| engine(FsError::io(error, &ended)))? {
        archives.push(entry.map_err(|error| engine(FsError::io(error, &ended)))?.file_name().to_string_lossy().into_owned());
    }
    archives.sort();
    for archive in archives {
        todo_doc(run, &archive, &ended.join(&archive).join(TODO_FILE_NAME), report)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    //! 기록 항목의 단위 시험(설계 TS1: I1~I5, 항목마다 옛 꼴 → 새 꼴, 출력 줄, 백업, 두 번째 실행 0).
    use super::*;
    use crate::clock::{FixedUtcClock, UtcInstant};
    use crate::git::scripted::ScriptedGit;
    use crate::out::{Encoding, Out, Sink};
    use crate::paths::home_at;
    use crate::tempdir::TempDir;
    use pm_pycompat::pyjson::loads;

    /// 2026-12-21T05:06:07+00:00.
    const AT: UtcInstant = UtcInstant { secs: 1_797_829_567, micros: 0 };
    const AT_TEXT: &str = "2026-12-21T05:06:07+00:00";
    const BACKUP_ROOT: &str = ".pm_import_backups/2026-12-21";

    struct Fixture {
        dir: TempDir,
        git: ScriptedGit,
        env: crate::env::Env,
        out: Out,
    }

    impl Fixture {
        fn new() -> Fixture {
            let sink = || Sink { writer: Box::new(std::io::sink()), terminal: false, encoding: Encoding::Utf8 };
            let fixture = Fixture { dir: TempDir::new(), git: ScriptedGit::new(), env: crate::env::Env::from_pairs(Vec::<(String, String)>::new()), out: Out::new(sink(), sink()) };
            std::fs::create_dir_all(fixture.root().join(".project_manager/.local")).unwrap();
            fixture
        }

        fn root(&self) -> PathBuf {
            self.dir.path().join("home")
        }

        fn path(&self, rel: &str) -> PathBuf {
            rel.split('/').fold(self.root(), |path, part| path.join(part))
        }

        fn write(&self, rel: &str, text: &str) {
            let path = self.path(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        fn read(&self, rel: &str) -> String {
            std::fs::read_to_string(self.path(rel)).unwrap()
        }

        /// 기록 항목을 한 번 돌린 결과.
        fn run(&self) -> Result<CloneReport, PmError> {
            let root = self.root();
            let ctx = Ctx { home: home_at(&root, None, None).unwrap(), cwd: &root, env: &self.env, git: &self.git, out: &self.out, clock: &FixedUtcClock(AT) };
            let mut report = CloneReport::default();
            clone_records(&ctx, BACKUP_ROOT, true, &mut report)?;
            Ok(report)
        }

        fn backups(&self) -> Vec<String> {
            let mut found = Vec::new();
            let base = self.path(BACKUP_ROOT);
            if base.exists() {
                collect(&base, &base, &mut found);
            }
            found.sort();
            found
        }

        /// `.project_manager/.local` 아래 파일과 바이트(잠금 파일 포함).
        fn local_tree(&self) -> Vec<(String, Vec<u8>)> {
            let base = self.path(".project_manager/.local");
            let mut names = Vec::new();
            collect(&base, &base, &mut names);
            names.sort();
            names.into_iter().map(|name| {
                let bytes = std::fs::read(name.split('/').fold(base.clone(), |path, part| path.join(part))).unwrap();
                (name, bytes)
            }).collect()
        }
    }

    fn collect(base: &Path, dir: &Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                collect(base, &path, found);
            } else {
                found.push(path.strip_prefix(base).unwrap().components().map(|part| part.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/"));
            }
        }
    }

    /// v2 새 꼴 기록 전부(대여·task·회귀·할 일).
    fn new_shape_home(fixture: &Fixture) {
        fixture.write(".project_manager/.local/worktree-leases.json", r#"{"leases": [{"slot": "work/app_1", "repo": "app", "session": "", "started": "t", "state": "idle"}], "tasks": [{"name": "main", "prefix": null, "started": "t", "closed_session": 2}]}"#);
        fixture.write(".project_manager/.local/tasks/main/todo.json", "{\n  \"next_id\": 2,\n  \"todos\": [{\"id\": 1, \"text\": \"t\", \"created\": \"2026-12-01T00:00:00+00:00\"}]\n}\n");
        fixture.write(".project_manager/.local/regression-old-task.json", "{\"scope\": \"x\"}");
    }

    /// I1: 새 꼴 기록만 있는 홈에서는 바뀐 파일(잠금 파일 포함)·백업·출력 0 이다.
    #[test]
    fn new_shape_records_change_nothing() {
        let fixture = Fixture::new();
        new_shape_home(&fixture);
        let before = fixture.local_tree();
        let report = fixture.run().unwrap();
        assert_eq!((report.changed, report.notices), (Vec::<String>::new(), Vec::<String>::new()));
        assert_eq!(fixture.local_tree(), before);
        assert!(fixture.backups().is_empty());
    }

    /// B22: 옛 칸을 지운다(대여 branch·pid, task open·pid·todos·session).
    #[test]
    fn lease_record_old_fields_are_dropped() {
        let fixture = Fixture::new();
        let leases = r#"{"leases": [{"slot": "work/app_1", "repo": "app", "branch": "x", "pid": 1, "state": "idle"}], "tasks": [{"name": "main", "prefix": null, "session": "", "started": "t", "open": false, "pid": 2, "todos": []}, {"name": "live", "prefix": null, "session": "s1", "started": "t"}]}"#;
        fixture.write(".project_manager/.local/worktree-leases.json", leases);
        let report = fixture.run().unwrap();
        assert_eq!(report.changed, [format!("  [클론] 대여 기록 옛 칸 지움: 대여 1행, task 2행 (백업: {BACKUP_ROOT}/.project_manager/.local/worktree-leases.json)")]);
        let written = loads(&fixture.read(".project_manager/.local/worktree-leases.json")).unwrap();
        let JValue::Arr(tasks) = written.get("tasks").unwrap() else { panic!() };
        assert!(tasks[0].get("todos").is_none() && tasks[0].get("open").is_none());
        assert!(written.get("leases").and_then(|rows| if let JValue::Arr(rows) = rows { rows[0].get("branch") } else { None }).is_none());
        assert_eq!(std::fs::read_to_string(fixture.path(&format!("{BACKUP_ROOT}/.project_manager/.local/worktree-leases.json"))).unwrap(), leases);
        assert!(tasks.iter().all(|task| task.get("session").is_none()));
        assert!(fixture.run().unwrap().changed.is_empty());
    }

    /// B26: 옛 시험 기록 셋을 백업한 뒤 지운다. 읽을 수 있는지는 보지 않는다. 다른 이름은 둔다.
    #[test]
    fn old_test_records_are_backed_up_and_removed() {
        let fixture = Fixture::new();
        let workspace = format!("regression-workspace-{}.json", "a".repeat(64));
        fixture.write(".project_manager/.local/regression.json", "{broken");
        fixture.write(".project_manager/.local/live-test.json", "{}");
        fixture.write(&format!(".project_manager/.local/{workspace}"), "[1]");
        // 대소문자만 다른 이름은 Windows 와 macOS 에서 위의 파일과 같은 파일이다.
        let kept = ["regression.jsonl".to_string(), format!("regression-workspace-{}.json", "B".repeat(64))];
        for name in &kept {
            fixture.write(&format!(".project_manager/.local/{name}"), "");
        }
        let report = fixture.run().unwrap();
        let old = ["live-test.json", workspace.as_str(), "regression.json"];
        let line = |name: &str| format!("  [클론] 옛 시험 기록 지움: {name} (백업: {BACKUP_ROOT}/.project_manager/.local/{name}). 시험을 다시 돌리면 새 기록이 생긴다");
        assert_eq!(report.changed, old.map(line));
        assert_eq!(fixture.backups(), old.map(|name| format!(".project_manager/.local/{name}")));
        assert!(old.iter().all(|name| !fixture.path(&format!(".project_manager/.local/{name}")).exists()));
        assert!(kept.iter().all(|name| fixture.path(&format!(".project_manager/.local/{name}")).exists()));
        assert!(fixture.run().unwrap().changed.is_empty());
    }

    /// I4: 읽기 권한이 없는 회귀 기록은 깨짐이 아니라 엔진 오류이고 지우지 않는다.
    #[cfg(unix)]
    #[test]
    fn unreadable_regression_record_is_an_engine_error() {
        use std::os::unix::fs::PermissionsExt;
        let fixture = Fixture::new();
        fixture.write(".project_manager/.local/regression.json", "{broken");
        let path = fixture.path(".project_manager/.local/regression.json");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        let readable = std::fs::read(&path).is_ok();
        let result = fixture.run();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        if readable {
            return; // 권한 검사를 건너뛰는 계정(root)에서는 이 갈래를 만들 수 없다.
        }
        assert!(matches!(result, Err(PmError::Engine(error)) if error.kind == "OS 오류"));
        assert!(path.exists() && fixture.backups().is_empty());
    }

    /// B33: 등록 task 와 보관 task 의 할 일 가운데 등록 시각이 엔진 꼴이 아닌 행을 다리 시각으로 채운다.
    #[test]
    fn todo_created_filled_for_registered_and_archived_tasks() {
        let fixture = Fixture::new();
        fixture.write(".project_manager/.local/worktree-leases.json", r#"{"leases": [], "tasks": [{"name": "main", "prefix": null, "started": "t"}]}"#);
        fixture.write(".project_manager/.local/tasks/main/todo.json", r#"{"next_id": 3, "todos": [{"id": 1, "text": "a", "created": ""}, {"id": 2, "text": "b", "created": "2026-12-01T00:00:00+00:00"}]}"#);
        fixture.write(".project_manager/.local/tasks/_ended/old-20261201/todo.json", r#"{"next_id": 2, "todos": [{"id": 1, "text": "c", "created": "2026-11-30"}]}"#);
        let report = fixture.run().unwrap();
        assert_eq!(report.changed, [
            format!("  [클론] 할 일 등록 시각 채움: main #1 ('' → {AT_TEXT})"),
            format!("  [클론] 할 일 등록 시각 채움: old-20261201 #1 ('2026-11-30' → {AT_TEXT})"),
        ]);
        let home = home_at(&fixture.root(), None, None).unwrap();
        let todos = crate::task_store::read_task_todos(&home, "main").unwrap();
        assert_eq!((todos[0].get("created"), todos[1].get("created")), (Some(&JValue::Str(AT_TEXT.into())), Some(&JValue::Str("2026-12-01T00:00:00+00:00".into()))));
        assert_eq!(fixture.backups(), [".project_manager/.local/tasks/_ended/old-20261201/todo.json", ".project_manager/.local/tasks/main/todo.json"]);
        assert!(fixture.run().unwrap().changed.is_empty());
    }
}
