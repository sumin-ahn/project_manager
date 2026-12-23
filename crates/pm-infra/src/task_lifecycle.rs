//! task 만들기·세션 열기(`bind_task`)·접두·할 일·세션 닫기·복원·종료 (Python `app/task_lifecycle.py`).
//!
//! 대여 기록의 task 행을 읽고 고치고 쓰는 구간은 대여 기록 잠금 한 번 안이다. 할 일 문서는 task 별 할 일 잠금 안이고 대여 기록
//! 잠금과 겹쳐 잡지 않는다. task 종료는 폴더 이름 바꾸기를 기록 쓰기보다 먼저 하고 기록은 한 번만 쓴다. 기록 쓰기가 실패하면
//! 이름을 되돌린다(설계 D5: 성공하거나 아무것도 바꾸지 않는다).

use crate::board_git::path_exists;
use crate::clock::{now_local, now_utc};
use crate::ctx::Ctx;
use crate::fs::{is_absent, FsError};
use crate::paths::{display, task_dir, task_pm_state_file};
use crate::pool_store::{find_task, read_records, Records};
use crate::session_store::SessionClaim;
use crate::task_store::{archive_dest, ensure_task_pm_state, read_todo_doc, task_archive_candidates, with_task_todo_lock, write_todo_doc};
use crate::worktree_git::{is_dirty, SlotGit};
use crate::worktree_pool::{locked, mark_released, slot_worktree, SlotOpError, SlotRefusal, STATE_LEASED};
use pm_core::exit::{EngineError, PmError};
use pm_core::platform::Os;
use pm_core::task_rules::validate_task_name;
use pm_core::bootstrap_report::TaskAction;
use pm_core::session_rules::PM_NAME;
use pm_core::worktree_records::{
    EndTaskResult, Lease, OpenedBy, ReopenTaskResult, SessionRow, Task, TaskActiveElsewhere, TaskArchived, TaskEndRefused, TaskReopenRefused,
};
use pm_pycompat::pyfmt::{py_repr_str, py_strip};
use pm_pycompat::pyjson::JValue;
use std::path::{Path, PathBuf};

const TODOS_KEY: &str = "todos";
const NEXT_ID_KEY: &str = "next_id";

/// task 이름 검사(쓰기 전). 거절은 Python `InvalidTaskName`.
fn check_name(name: &str, registered_repos: &[String]) -> Result<(), SlotOpError> {
    validate_task_name(name, registered_repos, Os::CURRENT).map_err(|error| SlotRefusal::InvalidTaskName(error).into())
}

fn new_task(ctx: &Ctx, name: &str) -> Task {
    Task { name: name.to_string(), prefix: None, started: now_utc(ctx.clock), closed_session: None, extra: Vec::new() }
}

/// 대여 기록 잠금 한 구간에서 읽고 고치고 한 번 쓴다. 거절이면 쓰지 않는다.
fn edit<T>(ctx: &Ctx, change: impl FnOnce(&mut Records) -> Result<T, SlotOpError>) -> Result<T, SlotOpError> {
    locked(ctx, || {
        let before = read_records(&ctx.home)?;
        let mut records = before.clone();
        let value = change(&mut records)?;
        records.write_changes(&ctx.home, &before)?;
        Ok(value)
    })
}

/// 이 task 의 `pm` 행. 없으면 번호가 빈 행을 만든다. PM 세션은 사용자가 띄운다.
fn pm_row<'r>(ctx: &Ctx, records: &'r mut Records, task: &str) -> Result<&'r mut SessionRow, SlotOpError> {
    if records.named(task, PM_NAME).is_none() {
        records.add_session(SessionRow::new(task, PM_NAME, "", OpenedBy::User, now_local(ctx.clock)?));
    }
    Ok(records.named_mut(task, PM_NAME).expect("방금 확인한 행"))
}

/// `_create_task_locked(home, tasks, name)` — 대여 기록 잠금 보유 전제. 같은 이름의 보관 폴더가 있으면 쓰기 전에 `TaskArchived`(Err
/// 안쪽), 아니면 첫 pm_state 를 보장하고 task 행과 `pm` 행을 더한다. `create_task` 와 `bind_task` 가 함께 쓴다.
fn create_locked(ctx: &Ctx, records: &mut Records, name: &str) -> Result<Result<Task, TaskArchived>, SlotOpError> {
    let archives = task_archive_candidates(&ctx.home, name)?;
    if !archives.is_empty() {
        return Ok(Err(TaskArchived { name: name.to_string(), archives }));
    }
    let task = new_task(ctx, name);
    ensure_task_pm_state(&ctx.home, name, ctx.clock)?;
    records.tasks.push(task.clone());
    pm_row(ctx, records, name)?;
    Ok(Ok(task))
}

/// `create_task(home, name, registered_repos=)` — task 정체성(닫힌 `pm` 행)과 첫 pm_state 를 만든다. 이미 있으면 None, 같은 이름의
/// 보관 폴더가 있으면 `TaskArchived`.
pub fn create_task(ctx: &Ctx, name: &str, registered_repos: &[String]) -> Result<Option<Task>, SlotOpError> {
    check_name(name, registered_repos)?;
    edit(ctx, |records| {
        if records.tasks.iter().any(|task| task.name == name) {
            return Ok(None);
        }
        match create_locked(ctx, records, name)? {
            Ok(task) => Ok(Some(task)),
            Err(archived) => Err(SlotRefusal::TaskArchived(archived).into()),
        }
    })
}

/// `bind_task` 의 성공 — 연 task 행, 새로 만들었는지, `--force` 로 다른 세션의 열린 task 를 이어받았는지, 같은 세션이라 닫은 다른 task
/// 이름.
#[derive(Debug, Clone, PartialEq)]
pub struct BindOutcome {
    pub task: Task,
    pub action: TaskAction,
    pub forced: bool,
    pub switched: Vec<String>,
}

/// `bind_task` 의 거절(쓰지 않았다).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindRefusal {
    /// 다른 세션이 종료 기록 없이 연 task(`--force` 없음).
    Elsewhere(TaskActiveElsewhere),
    /// 행이 없고 같은 이름의 보관 폴더가 있다.
    Archived(TaskArchived),
    /// 행이 있는데(재개·강제) pm_state 가 없다(Python 은 다시 만들고 계속한다, D4).
    PmStateMissing(PathBuf),
    /// 이 하네스 세션은 역할 세션으로 등록돼 있다(task, 이름).
    RoleSession(String, String),
}

/// 같은 세션(앞뒤 공백을 뗀 값)이 연 다른 task 의 `pm` 행을 닫고 그 task 를 이름 순으로 돌려준다.
fn close_other_tasks_of_session(records: &mut Records, name: &str, session: &str) -> Vec<String> {
    let mut closed: Vec<String> = Vec::new();
    for row in records.sessions.iter_mut() {
        if row.is_pm() && row.task != name && !row.session.is_empty() && py_strip(&row.session) == py_strip(session) {
            closed.push(row.task.clone());
            row.session = String::new();
        }
    }
    closed.sort();
    closed
}

/// `bind_task(home, name, session=, registered_repos=)` 와 `--force` 의 닫기를 대여 기록 잠금 한 구간에서 한다. 잠금 안에서 행을
/// 엄격히 다시 읽어 판정한다(그 사이 다른 세션이 열었으면 `Elsewhere`). 쓰기는 한 번이고 거절은 아무것도 쓰지 않는다. task 행이 없으면
/// 새로 만들고(pm_state 첫 생성), 닫혔거나 같은 세션이 연 task 는 재개한다. 다른 세션이 연 task 는 `force` 면 이어받는다. 어느 쪽이든
/// 같은 세션이 연 다른 task 는 같은 쓰기에서 닫는다. 연 세션은 `pm` 행에 적고, 행과 등록 번호가 남아 편지가 이어진다.
pub fn bind_task(
    ctx: &Ctx,
    name: &str,
    claim: &SessionClaim,
    registered_repos: &[String],
    force: bool,
) -> Result<Result<BindOutcome, BindRefusal>, SlotOpError> {
    check_name(name, registered_repos)?;
    let session = claim.session.as_str();
    if session.is_empty() {
        return Err(SlotRefusal::Value(format!("task {} 를 열 하네스 세션 ID 가 비어 있다", py_repr_str(name))).into());
    }
    edit(ctx, |records| {
        if let Some(role) = records.by_session(session).filter(|row| !row.is_pm()) {
            return Ok(Err(BindRefusal::RoleSession(role.task.clone(), role.name.clone())));
        }
        let (task, action, forced) = match records.tasks.iter().position(|task| task.name == name) {
            None => match create_locked(ctx, records, name)? {
                Ok(task) => (task, TaskAction::Created, false),
                Err(archived) => return Ok(Err(BindRefusal::Archived(archived))),
            },
            Some(index) => {
                let elsewhere = records.named(name, PM_NAME).is_some_and(|row| !row.session.is_empty() && row.session != session);
                if elsewhere && !force {
                    let started = records.tasks[index].started.clone();
                    return Ok(Err(BindRefusal::Elsewhere(TaskActiveElsewhere { name: name.to_string(), started })));
                }
                let pm_state = task_pm_state_file(&ctx.home, name);
                if !path_exists(&pm_state)? {
                    return Ok(Err(BindRefusal::PmStateMissing(pm_state)));
                }
                records.tasks[index].closed_session = None;
                (records.tasks[index].clone(), TaskAction::Resumed, elsewhere)
            }
        };
        let switched = close_other_tasks_of_session(records, name, session);
        let row = pm_row(ctx, records, name)?;
        row.session = session.to_string();
        row.harness = claim.harness.clone();
        row.permission = claim.permission.clone();
        Ok(Ok(BindOutcome { task, action, forced, switched }))
    })
}

/// task 행 하나를 고쳐 쓴다(없으면 None).
fn update_task(ctx: &Ctx, name: &str, change: impl FnOnce(&mut Task)) -> Result<Option<Task>, SlotOpError> {
    check_name(name, &[])?;
    edit(ctx, |records| {
        let Some(target) = records.tasks.iter_mut().find(|task| task.name == name) else { return Ok(None) };
        change(target);
        Ok(Some(target.clone()))
    })
}

/// `set_task_prefix(home, name, prefix)` — task 행의 board 접두를 바꾼다(None 이면 지운다). task 가 없으면 None.
pub fn set_task_prefix(ctx: &Ctx, name: &str, prefix: Option<&str>) -> Result<Option<Task>, SlotOpError> {
    update_task(ctx, name, |task| task.prefix = prefix.map(str::to_string))
}

/// `close_task_session(home, name)` — `pm` 행의 session 을 비운다(종료 기록). 닫은 차수를 주면 task 행에 함께 쓴다. task 가 없으면
/// None 이다.
fn close_session(ctx: &Ctx, name: &str, closed_session: Option<u64>) -> Result<Option<Task>, SlotOpError> {
    check_name(name, &[])?;
    edit(ctx, |records| {
        let Some(target) = records.tasks.iter_mut().find(|task| task.name == name) else { return Ok(None) };
        target.closed_session = closed_session.or(target.closed_session);
        let task = target.clone();
        if let Some(row) = records.named_mut(name, PM_NAME) {
            row.session = String::new();
        }
        Ok(Some(task))
    })
}

/// 종료 기록 — `pm` 행의 session 을 비운다. 행과 등록 번호는 남는다. task 가 없으면 None.
pub fn close_task_session(ctx: &Ctx, name: &str) -> Result<Option<Task>, SlotOpError> {
    close_session(ctx, name, None)
}

/// 핸드오프 종료 기록 — `pm` 행의 session 을 비우고 닫은 차수를 task 행에 쓴다(한 번의 쓰기). 다음 핸드오프는 열리지 않은 이 task 에서
/// 그 차수를 다시 쓴다(같은 차수 다시 실행). task 가 없으면 None.
pub fn close_task_session_after_handoff(ctx: &Ctx, name: &str, session_num: u64) -> Result<Option<Task>, SlotOpError> {
    close_session(ctx, name, Some(session_num))
}

/// 할 일 문서의 칸(검사된 문서라 꼴이 맞다).
fn doc_field<'d>(doc: &'d mut JValue, key: &str) -> &'d mut JValue {
    match doc {
        JValue::Obj(pairs) => &mut pairs.iter_mut().find(|(k, _)| k == key).expect("검사한 할 일 문서").1,
        _ => unreachable!("검사한 할 일 문서는 객체다"),
    }
}

fn todo_rows(doc: &mut JValue) -> &mut Vec<JValue> {
    match doc_field(doc, TODOS_KEY) {
        JValue::Arr(rows) => rows,
        _ => unreachable!("검사한 할 일 문서의 todos 는 배열이다"),
    }
}

/// `add_task_todo(home, name, text)` — task 의 할 일을 하나 더하고 갱신된 목록을 돌려준다(ID 는 `next_id`, 다시 쓰지 않는다).
/// 빈 내용은 `ValueError`, task 가 없으면 None.
pub fn add_task_todo(ctx: &Ctx, name: &str, text: &str) -> Result<Option<Vec<JValue>>, SlotOpError> {
    check_name(name, &[])?;
    let body = py_strip(text);
    if body.is_empty() {
        return Err(SlotRefusal::Value(format!("task {} 에 넣을 todo 내용이 비어 있다", py_repr_str(name))).into());
    }
    if find_task(&ctx.home, name)?.is_none() {
        return Ok(None);
    }
    let todos = with_task_todo_lock(&ctx.home, name, || {
        let mut doc = read_todo_doc(&ctx.home, name)?;
        let next_id = doc_field(&mut doc, NEXT_ID_KEY).clone();
        let following = match &next_id {
            JValue::Int(number) => number.checked_add(1).map(JValue::Int),
            _ => None,
        }
        .ok_or_else(|| EngineError::new("범위 초과", "할 일 next_id 가 이 판이 다루는 정수 범위를 넘는다"))?;
        let row = JValue::Obj(vec![
            ("id".to_string(), next_id),
            ("text".to_string(), JValue::Str(body.to_string())),
            ("created".to_string(), JValue::Str(now_utc(ctx.clock))),
        ]);
        todo_rows(&mut doc).push(row);
        *doc_field(&mut doc, NEXT_ID_KEY) = following;
        write_todo_doc(&ctx.home, name, &doc)?;
        Ok(todo_rows(&mut doc).clone())
    })?;
    Ok(Some(todos))
}

/// `close_task_todo(home, name, todo_id)` — 열린 할 일 하나를 ID 로 지우고 `(남은 목록, 지운 항목)`. 없는 ID 는 `LookupError`, task
/// 가 없으면 None.
pub fn close_task_todo(ctx: &Ctx, name: &str, todo_id: i64) -> Result<Option<(Vec<JValue>, JValue)>, SlotOpError> {
    check_name(name, &[])?;
    if find_task(&ctx.home, name)?.is_none() {
        return Ok(None);
    }
    let mut missing = None;
    let result = with_task_todo_lock(&ctx.home, name, || {
        let mut doc = read_todo_doc(&ctx.home, name)?;
        let rows = todo_rows(&mut doc);
        let Some(index) = rows.iter().position(|todo| todo.get("id") == Some(&JValue::Int(i128::from(todo_id)))) else {
            let open: Vec<String> = rows.iter().map(|todo| format!("#{}", todo_id_text(todo.get("id")))).collect();
            let open = if open.is_empty() { "없음".to_string() } else { open.join(", ") };
            missing = Some(format!("todo #{todo_id} 는 task {} 에 없다 (열린 ID: {open})", py_repr_str(name)));
            return Ok(None);
        };
        let removed = rows.remove(index);
        let left = rows.clone();
        write_todo_doc(&ctx.home, name, &doc)?;
        Ok(Some((left, removed)))
    })?;
    match (result, missing) {
        (Some(done), _) => Ok(Some(done)),
        (None, Some(text)) => Err(SlotRefusal::NoTodo(text).into()),
        (None, None) => unreachable!("없는 ID 글을 담았다"),
    }
}

/// Python `str(todo['id'])`(검사한 문서라 정수).
fn todo_id_text(value: Option<&JValue>) -> String {
    match value {
        Some(JValue::Int(number)) => number.to_string(),
        Some(JValue::BigInt(text)) => text.clone(),
        _ => unreachable!("검사한 할 일 ID 는 정수다"),
    }
}

// ── 복원 ─────────────────────────────────────────────────────────────────

fn reopen_refused(name: &str, reason: String, archives: &[PathBuf], moved: Option<(&Path, &Path)>) -> SlotOpError {
    SlotRefusal::TaskReopenRefused(TaskReopenRefused {
        name: name.to_string(),
        reason,
        archives: archives.to_vec(),
        moved_from: moved.map(|(from, _)| from.to_path_buf()),
        moved_to: moved.map(|(_, to)| to.to_path_buf()),
    })
    .into()
}

/// 보관 이름 인자가 단일 마디인가(Python 의 basename 확인).
fn plain_basename(archive: &str) -> bool {
    let path = Path::new(archive);
    !archive.is_empty()
        && archive != "."
        && archive != ".."
        && !path.is_absolute()
        && !archive.contains('/')
        && !archive.contains('\\')
        && path.file_name().is_some_and(|name| name == archive)
}

/// 경로에 무엇이 있는가(링크 자체 포함, Python `exists() or is_symlink()`). 없음·중간이 폴더 아님만 거짓.
fn present(path: &Path) -> Result<bool, SlotOpError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if is_absent(&error) => Ok(false),
        Err(error) => Err(FsError::io(error, path).into()),
    }
}

/// 두 경로를 품는 이름 바꾸기 실패(Python `str(OSError)` 꼴 `… : 'src' -> 'dst'`).
fn rename(src: &Path, dst: &Path) -> Result<(), FsError> {
    std::fs::rename(src, dst).map_err(|error| FsError::Io { error, path: Some(display(src)), path2: Some(display(dst)) })
}

/// `reopen_task(home, name, archive=)` — 종료 보관 폴더를 같은 task 로 되살린다. 확인을 다 한 뒤 폴더 이름을 바꾸고 기록을 한 번
/// 쓴다. 쓰기가 실패하면 이름을 되돌린다(되돌리기도 실패하면 두 경로를 품는다).
pub fn reopen_task(ctx: &Ctx, name: &str, archive: Option<&str>) -> Result<ReopenTaskResult, SlotOpError> {
    check_name(name, &[])?;
    if let Some(archive) = archive.filter(|archive| !plain_basename(archive)) {
        return Err(reopen_refused(name, format!("부적합 archive basename {}", py_repr_str(archive)), &[], None));
    }
    locked(ctx, || {
        let before = read_records(&ctx.home)?;
        if before.tasks.iter().any(|task| task.name == name) {
            return Err(reopen_refused(name, "활성 task 기록 행이 이미 존재함".to_string(), &[], None));
        }
        let active = task_dir(&ctx.home, name);
        if present(&active)? {
            return Err(reopen_refused(name, format!("활성 task 폴더가 이미 존재함: {}", display(&active)), &[], None));
        }
        let candidates = task_archive_candidates(&ctx.home, name)?;
        if candidates.is_empty() {
            return Err(reopen_refused(name, "복원할 종료 archive가 없음".to_string(), &[], None));
        }
        let file_name = |path: &PathBuf| path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let selected = match archive {
            None if candidates.len() != 1 => {
                let names: Vec<String> = candidates.iter().map(file_name).collect();
                let reason = format!("archive 후보가 여러 개라 --archive exact basename이 필요함: {}", names.join(", "));
                return Err(reopen_refused(name, reason, &candidates, None));
            }
            None => candidates[0].clone(),
            Some(archive) => match candidates.iter().find(|path| file_name(path) == archive) {
                Some(path) => path.clone(),
                None => {
                    let reason = format!("archive 후보에 없는 basename {}", py_repr_str(archive));
                    return Err(reopen_refused(name, reason, &candidates, None));
                }
            },
        };
        let task = new_task(ctx, name);
        let moved = Some((selected.as_path(), active.as_path()));
        if let Err(error) = rename(&selected, &active) {
            return Err(reopen_refused(name, format!("archive rename 실패: {error}"), &candidates, moved));
        }
        let mut records = before.clone();
        records.tasks.push(task.clone());
        pm_row(ctx, &mut records, name)?;
        if let Err(write_error) = records.write_changes(&ctx.home, &before) {
            let write_text = write_error.detail.clone();
            return Err(match rename(&active, &selected) {
                Ok(()) => reopen_refused(
                    name,
                    format!("슬롯 대여 기록 파일 replace 실패; archive 원위치 보상 완료: {write_text}"),
                    &candidates,
                    moved,
                ),
                Err(rollback) => reopen_refused(
                    name,
                    format!("슬롯 대여 기록 파일 replace 실패({write_text}); 보상 rename도 실패({rollback})"),
                    &candidates,
                    moved,
                ),
            });
        }
        Ok(ReopenTaskResult { name: name.to_string(), moved_from: selected, moved_to: active, task })
    })
}

// ── 종료 ─────────────────────────────────────────────────────────────────

fn end_refused(name: &str, reason: &str) -> SlotOpError {
    SlotRefusal::TaskEndRefused(TaskEndRefused { name: name.to_string(), reason: reason.to_string() }).into()
}

/// 보유 슬롯 가운데 커밋 안 한 변경이 있는 슬롯(폴더가 없으면 확인하지 않는다, `.git` 없는 폴더는 E1).
fn dirty_slots(ctx: &Ctx, owned: &[&Lease]) -> Result<Vec<String>, SlotOpError> {
    let mut dirty = Vec::new();
    for lease in owned {
        if let Some(path) = slot_worktree(ctx, &lease.slot)? {
            if is_dirty(&SlotGit::new(ctx.git, ctx.env, &path)?)? {
                dirty.push(lease.slot.clone());
            }
        }
    }
    dirty.sort();
    Ok(dirty)
}

/// 이름을 바꾼 task 폴더를 되돌린다(되돌리기 실패는 원인 줄). 이 호출이 만든 `_ended/` 는 비었으면 지운다.
fn undo_archive_move(error: EngineError, src: &Path, dest: &Path, created_parent: Option<&Path>) -> EngineError {
    let mut error = error;
    match rename(dest, src) {
        Ok(()) => {
            if let Some(parent) = created_parent {
                if let Err(cleanup) = std::fs::remove_dir(parent) {
                    error = error.caused_by(format!("만든 보관 폴더를 지우지 못했다: {}", FsError::io(cleanup, parent)));
                }
            }
        }
        Err(rollback) => {
            error = error.caused_by(format!("task 폴더를 되돌리지 못했다({}): {rollback}", rollback.type_name()));
        }
    }
    error
}

/// `end_task(home, name)` — 보유 슬롯에 커밋 안 한 변경이 있으면 거절 결과(아무것도 바꾸지 않음). 없으면 task 폴더를 보관 자리로
/// 옮기고(이름 바꾸기), 보유 슬롯 반납과 task 행 지우기를 한 번에 쓴다(설계 D5·D6). 이름 바꾸기 실패는 엔진 오류이고 아무것도
/// 바뀌지 않는다. 기록 쓰기 실패면 이름을 되돌린다.
pub fn end_task(ctx: &Ctx, name: &str) -> Result<EndTaskResult, SlotOpError> {
    check_name(name, &[])?;
    locked(ctx, || {
        let before = read_records(&ctx.home)?;
        let mut records = before.clone();
        if !records.tasks.iter().any(|task| task.name == name) {
            return Err(end_refused(name, "등록 task가 아님"));
        }
        if records.task_open(name) {
            return Err(end_refused(name, "종료 기록이 없음(세션이 열린 채로 남아 있음)"));
        }
        let roles: Vec<String> =
            records.sessions.iter().filter(|row| row.task == name && !row.is_pm()).map(|row| format!("`pm session end {} --task {name}`", row.name)).collect();
        if !roles.is_empty() {
            return Err(end_refused(name, &format!("역할 세션이 남아 있음. 먼저 끝낸다: {}", roles.join(", "))));
        }
        let owned: Vec<&Lease> = records.leases.iter().filter(|lease| lease.state == STATE_LEASED && lease.session == name).collect();
        let dirty = dirty_slots(ctx, &owned)?;
        if !dirty.is_empty() {
            return Ok(EndTaskResult { name: name.to_string(), released: Vec::new(), dirty, moved_from: None, moved_to: None });
        }
        let src = task_dir(&ctx.home, name);
        let mut moved = None;
        if path_exists(&src)? {
            let dest = archive_dest(&ctx.home, name, ctx.clock)?;
            let parent = dest.parent().expect("보관 자리는 _ended 아래").to_path_buf();
            let created_parent = !path_exists(&parent)?;
            std::fs::create_dir_all(&parent).map_err(|error| FsError::io(error, &parent))?;
            if let Err(error) = rename(&src, &dest) {
                let mut engine = EngineError::from(error);
                if created_parent {
                    if let Err(cleanup) = std::fs::remove_dir(&parent) {
                        engine = engine.caused_by(format!("만든 보관 폴더를 지우지 못했다: {}", FsError::io(cleanup, &parent)));
                    }
                }
                return Err(engine.into());
            }
            moved = Some((src.clone(), dest, created_parent.then_some(parent)));
        }
        let mut released = Vec::new();
        for lease in records.leases.iter_mut().filter(|lease| lease.state == STATE_LEASED && lease.session == name) {
            mark_released(lease);
            released.push(lease.slot.clone());
        }
        records.tasks.retain(|task| task.name != name);
        records.sessions.retain(|row| row.task != name);
        if let Err(error) = records.write_changes(&ctx.home, &before) {
            return Err(match &moved {
                Some((src, dest, created)) => SlotOpError::Pm(PmError::Engine(undo_archive_move(error, src, dest, created.as_deref()))),
                None => error.into(),
            });
        }
        released.sort();
        let (moved_from, moved_to) = match moved {
            Some((src, dest, _)) => (Some(src), Some(dest)),
            None => (None, None),
        };
        Ok(EndTaskResult { name: name.to_string(), released, dirty: Vec::new(), moved_from, moved_to })
    })
}

#[cfg(test)]
mod tests {
    //! Python `test_worktree_pool.py` 의 이 모듈 몫(설계 시험 대응표 `task_lifecycle::tests`)과 설계 D5·D6, 6.2·6.3절, 민감도 S4.
    use super::*;
    use crate::paths::{leases_file, task_pm_state_file, task_pm_state_template_file, tasks_dir};
    use crate::pool_store::{edit_records, with_lease_lock};
    use crate::session_store::testclaim::pm_claim;
    use crate::worktree_pool::fake::*;
    use pm_core::worktree_records::Task;

    fn refusal(error: SlotOpError) -> SlotRefusal {
        match error {
            SlotOpError::Refused(refusal) => refusal,
            other => panic!("거절이 아니다: {other}"),
        }
    }

    /// (task, 연 세션) 들로 기록의 task 행과 `pm` 행을 바꾼다. 빈 세션은 닫힌 task 다.
    fn seed_tasks(home: &PoolHome, tasks: &[(&str, &str)]) {
        edit_records(&home.home, |records| {
            records.tasks.clear();
            records.sessions.clear();
            for (name, session) in tasks {
                records.tasks.push(Task { name: name.to_string(), prefix: None, started: "t".into(), closed_session: None, extra: Vec::new() });
                let row = SessionRow::new(name, PM_NAME, "claude", OpenedBy::User, "t".into());
                records.add_session(SessionRow { session: session.to_string(), ..row });
            }
            Ok(())
        })
        .unwrap();
    }

    fn tasks(home: &PoolHome) -> Vec<Task> {
        read_records(&home.home).unwrap().tasks
    }

    /// 그 task 의 `pm` 행에 적힌 하네스 세션.
    fn session_of(home: &PoolHome, task: &str) -> String {
        read_records(&home.home).unwrap().named(task, PM_NAME).map(|row| row.session.clone()).unwrap_or_default()
    }

    fn template(home: &PoolHome) {
        let path = task_pm_state_template_file(&home.home);
        std::fs::write(path, "{{DATE}}\n## 세션 식별 (현재까지 사용된 이름)\n최근 N 차 (sliding window, 기본 3 차):\n").unwrap();
    }

    #[test]
    fn create_task_makes_row_and_pm_state_once() {
        let home = PoolHome::new();
        template(&home);
        let git = FakeGit::new();
        let created = create_task(&home.ctx(&git), "t1", &[]).unwrap().unwrap();
        assert_eq!((session_of(&home, "t1").as_str(), created.started.as_str(), created.prefix.clone()), ("", "2026-12-10T00:00:00+00:00", None));
        assert!(std::fs::read_to_string(task_pm_state_file(&home.home, "t1")).unwrap().starts_with("2026-12-10\n"));
        assert_eq!(create_task(&home.ctx(&git), "t1", &[]).unwrap(), None);
        assert_eq!(tasks(&home), vec![created]);
        let reserved = refusal(create_task(&home.ctx(&git), "R_1", &["R".to_string()]).unwrap_err());
        assert_eq!(reserved.type_name(), "InvalidTaskName");
        assert!(git.calls.borrow().is_empty());
    }

    #[test]
    fn create_task_refuses_archived_name() {
        let home = PoolHome::new();
        template(&home);
        std::fs::create_dir_all(tasks_dir(&home.home).join("_ended/t1-20261201")).unwrap();
        let git = FakeGit::new();
        let error = refusal(create_task(&home.ctx(&git), "t1", &[]).unwrap_err());
        assert_eq!(error.to_string(), "task 't1' 은(는) 종료 archive로 보관됨 (t1-20261201) — task reopen 필요");
        assert!(tasks(&home).is_empty() && !task_dir(&home.home, "t1").exists());
    }

    #[test]
    fn prefix_and_session_updates() {
        let home = PoolHome::new();
        seed_tasks(&home, &[("t1", "s1")]);
        let git = FakeGit::new();
        let ctx = home.ctx(&git);
        assert_eq!(set_task_prefix(&ctx, "t1", Some("pay")).unwrap().unwrap().prefix.as_deref(), Some("pay"));
        assert_eq!(set_task_prefix(&ctx, "t1", None).unwrap().unwrap().prefix, None);
        assert_eq!(set_task_prefix(&ctx, "none", Some("x")).unwrap(), None);
        assert!(close_task_session(&ctx, "t1").unwrap().is_some() && session_of(&home, "t1").is_empty());
        assert_eq!(close_task_session(&ctx, "none").unwrap(), None);
        assert_eq!(refusal(close_task_session(&ctx, "../x").unwrap_err()).type_name(), "InvalidTaskName");
    }

    /// 할 일 ID 는 `next_id` 에서 받고 지운 번호를 다시 쓰지 않는다. 없는 ID 는 `LookupError`, 빈 내용은 `ValueError`.
    #[test]
    fn todo_ids_are_not_reused() {
        let home = PoolHome::new();
        seed_tasks(&home, &[("t1", "")]);
        let git = FakeGit::new();
        let ctx = home.ctx(&git);
        assert_eq!(add_task_todo(&ctx, "t1", "  첫 일 ").unwrap().unwrap().len(), 1);
        add_task_todo(&ctx, "t1", "둘째").unwrap();
        let (left, removed) = close_task_todo(&ctx, "t1", 1).unwrap().unwrap();
        assert_eq!((left.len(), removed.get("text")), (1, Some(&JValue::Str("첫 일".into()))));
        let added = add_task_todo(&ctx, "t1", "셋째").unwrap().unwrap();
        assert_eq!(added.iter().map(|todo| todo.get("id").cloned().unwrap()).collect::<Vec<_>>(), [JValue::Int(2), JValue::Int(3)]);
        let missing = refusal(close_task_todo(&ctx, "t1", 9).unwrap_err());
        assert_eq!((missing.type_name(), missing.to_string().as_str()), ("값 오류", "todo #9 는 task 't1' 에 없다 (열린 ID: #2, #3)"));
        assert_eq!(refusal(add_task_todo(&ctx, "t1", " \t").unwrap_err()).to_string(), "task 't1' 에 넣을 todo 내용이 비어 있다");
        assert_eq!(add_task_todo(&ctx, "none", "x").unwrap(), None);
        assert_eq!(close_task_todo(&ctx, "none", 1).unwrap(), None);
        assert!(!task_dir(&home.home, "none").exists());
    }

    // ── 종료 ──

    fn ended_home() -> PoolHome {
        let home = PoolHome::new();
        home.make_slot("work/R_1");
        home.seed(&[lease("work/R_1", "R", "t1", "leased"), lease("work/R_2", "R", "t2", "leased")]);
        seed_tasks(&home, &[("t1", ""), ("t2", "")]);
        std::fs::create_dir_all(task_dir(&home.home, "t1")).unwrap();
        std::fs::write(task_pm_state_file(&home.home, "t1"), "state").unwrap();
        home
    }

    #[test]
    fn end_task_releases_moves_and_drops_row() {
        let home = ended_home();
        let git = FakeGit::new();
        let result = end_task(&home.ctx(&git), "t1").unwrap();
        let dest = tasks_dir(&home.home).join("_ended/t1-20261210");
        assert_eq!(result.released, ["work/R_1"]);
        assert_eq!((result.moved_from, result.moved_to.as_deref()), (Some(task_dir(&home.home, "t1")), Some(dest.as_path())));
        assert_eq!(std::fs::read_to_string(dest.join("pm_state.md")).unwrap(), "state");
        assert!(!task_dir(&home.home, "t1").exists());
        assert_eq!(home.lease("work/R_1").unwrap().state, "idle");
        assert_eq!(home.lease("work/R_2").unwrap().session, "t2");
        assert_eq!(tasks(&home).iter().map(|task| task.name.as_str()).collect::<Vec<_>>(), ["t2"]);
        assert_eq!(git.argvs(), [vec!["status", "--porcelain"]]);
    }

    #[test]
    fn end_task_refusals_change_nothing() {
        let home = ended_home();
        let before = std::fs::read(leases_file(&home.home)).unwrap();
        let git = FakeGit::new();
        git.dirty.set(true);
        let result = end_task(&home.ctx(&git), "t1").unwrap();
        assert_eq!((result.dirty, result.released.len(), result.moved_to), (vec!["work/R_1".to_string()], 0, None));
        seed_tasks(&home, &[("t1", "s9"), ("t2", "")]);
        let before_open = std::fs::read(leases_file(&home.home)).unwrap();
        assert_eq!(refusal(end_task(&home.ctx(&git), "t1").unwrap_err()).to_string(), "task 't1' 종료 거부 — 종료 기록이 없음(세션이 열린 채로 남아 있음)");
        assert_eq!(refusal(end_task(&home.ctx(&git), "t9").unwrap_err()).to_string(), "task 't9' 종료 거부 — 등록 task가 아님");
        assert_eq!(std::fs::read(leases_file(&home.home)).unwrap(), before_open);
        assert!(task_dir(&home.home, "t1").exists());
        let _ = before;
    }

    /// 다른 동작 D5(민감도 S4): 보관 자리를 만들지 못하면(자리에 파일) 엔진 오류이고 기록·폴더가 그대로다.
    #[test]
    fn end_task_move_failure_changes_nothing() {
        let home = ended_home();
        std::fs::write(tasks_dir(&home.home).join("_ended"), "file in place").unwrap();
        let before = std::fs::read(leases_file(&home.home)).unwrap();
        let git = FakeGit::new();
        let error = end_task(&home.ctx(&git), "t1").unwrap_err();
        assert!(error.engine_error().is_some(), "{error}");
        assert_eq!(std::fs::read(leases_file(&home.home)).unwrap(), before);
        assert_eq!(std::fs::read_to_string(task_pm_state_file(&home.home, "t1")).unwrap(), "state");
    }

    /// 다른 동작 D5: 이름을 바꾼 뒤 기록 쓰기가 실패하면(기록 임시 자리에 폴더) 이름을 되돌리고 만든 `_ended/` 를 지운다.
    #[test]
    fn end_task_write_failure_moves_folder_back() {
        let home = ended_home();
        let before = std::fs::read(leases_file(&home.home)).unwrap();
        std::fs::create_dir_all(leases_file(&home.home).with_extension("json.tmp")).unwrap();
        let git = FakeGit::new();
        let error = end_task(&home.ctx(&git), "t1").unwrap_err();
        assert!(error.engine_error().is_some(), "{error}");
        assert_eq!(std::fs::read(leases_file(&home.home)).unwrap(), before);
        assert_eq!(std::fs::read_to_string(task_pm_state_file(&home.home, "t1")).unwrap(), "state");
        assert!(!tasks_dir(&home.home).join("_ended").exists());
    }

    // ── 복원 ──

    #[test]
    fn reopen_task_restores_single_archive() {
        let home = PoolHome::new();
        let archive = tasks_dir(&home.home).join("_ended/t1-20261201");
        std::fs::create_dir_all(&archive).unwrap();
        std::fs::write(archive.join("pm_state.md"), "old").unwrap();
        let git = FakeGit::new();
        let result = reopen_task(&home.ctx(&git), "t1", None).unwrap();
        assert_eq!((result.moved_from, result.moved_to.clone()), (archive.clone(), task_dir(&home.home, "t1")));
        assert_eq!(std::fs::read_to_string(task_pm_state_file(&home.home, "t1")).unwrap(), "old");
        assert_eq!(tasks(&home), vec![result.task]);
        let again = refusal(reopen_task(&home.ctx(&git), "t1", None).unwrap_err());
        assert_eq!(again.to_string(), "task 't1' reopen 거부 — 활성 task 기록 행이 이미 존재함");
    }

    #[test]
    fn reopen_task_refusals() {
        let home = PoolHome::new();
        let ended = tasks_dir(&home.home).join("_ended");
        std::fs::create_dir_all(ended.join("t1-20261201")).unwrap();
        std::fs::create_dir_all(ended.join("t1-20261202")).unwrap();
        let git = FakeGit::new();
        let ctx = home.ctx(&git);
        assert_eq!(
            refusal(reopen_task(&ctx, "t1", None).unwrap_err()).to_string(),
            "task 't1' reopen 거부 — archive 후보가 여러 개라 --archive exact basename이 필요함: t1-20261201, t1-20261202"
        );
        assert_eq!(refusal(reopen_task(&ctx, "t1", Some("../x")).unwrap_err()).to_string(), "task 't1' reopen 거부 — 부적합 archive basename '../x'");
        assert_eq!(refusal(reopen_task(&ctx, "t1", Some("t1-20261203")).unwrap_err()).to_string(), "task 't1' reopen 거부 — archive 후보에 없는 basename 't1-20261203'");
        assert_eq!(refusal(reopen_task(&ctx, "t2", None).unwrap_err()).to_string(), "task 't2' reopen 거부 — 복원할 종료 archive가 없음");
        std::fs::create_dir_all(task_dir(&home.home, "t1")).unwrap();
        let active = refusal(reopen_task(&ctx, "t1", Some("t1-20261201")).unwrap_err());
        assert!(active.to_string().contains("활성 task 폴더가 이미 존재함"), "{active}");
    }

    /// 6.3절(G21): 기록 쓰기가 실패하면 보관 폴더를 제자리로 되돌리고 경로를 품은 거절.
    #[test]
    fn reopen_task_write_failure_rolls_back() {
        let home = PoolHome::new();
        let archive = tasks_dir(&home.home).join("_ended/t1-20261201");
        std::fs::create_dir_all(&archive).unwrap();
        std::fs::create_dir_all(leases_file(&home.home).with_extension("json.tmp")).unwrap();
        let git = FakeGit::new();
        let error = refusal(reopen_task(&home.ctx(&git), "t1", None).unwrap_err());
        let text = error.to_string();
        assert!(text.contains("슬롯 대여 기록 파일 replace 실패; archive 원위치 보상 완료:"), "{text}");
        assert!(text.ends_with(&format!("(archive={}, active={})", display(&archive), display(&task_dir(&home.home, "t1")))), "{text}");
        assert!(archive.exists() && !task_dir(&home.home, "t1").exists());
    }

    // ── 형제 행 보존·이름 검사 순서·잠금 ──

    const SIBLING_RECORDS: &str = r#"{"leases": [{"slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased"}], "tasks": [{"name": "job1", "prefix": "PAY", "pid": 111, "started": "t"}, {"name": "job2", "prefix": "acc", "pid": 222, "started": "t"}], "future_top_level": {"x": 1}}"#;

    fn raw_records(home: &PoolHome) -> JValue {
        pm_pycompat::pyjson::loads(&std::fs::read_to_string(leases_file(&home.home)).unwrap()).unwrap()
    }

    fn task_row<'r>(records: &'r JValue, name: &str) -> &'r JValue {
        match records.get("tasks") {
            Some(JValue::Arr(rows)) => rows.iter().find(|row| row.get("name") == Some(&JValue::Str(name.into()))).unwrap(),
            other => panic!("tasks 가 배열이 아니다: {other:?}"),
        }
    }

    /// Python `test_close_task_session_preserves_sibling_leases_and_tasks`·`test_set_task_prefix_preserves_sibling_leases_and_tasks`·
    /// `test_create_task_preserves_sibling_leases_collection`·`test_task_todo_write_leaves_the_lease_records_untouched`: task 행 쓰기는
    /// 대상 행만 바꾸고 `leases`·다른 task·모르는 최상위 키를 그대로 둔다. 옛 `pid` 는 모르는 키로 남는다(앞 티켓의 다른 동작 6, Python
    /// 은 지운다). 할 일 쓰기는 대여 기록 파일을 건드리지 않는다.
    #[test]
    fn task_row_writes_keep_sibling_collections() {
        let home = PoolHome::new();
        template(&home);
        std::fs::write(leases_file(&home.home), SIBLING_RECORDS).unwrap();
        let git = FakeGit::new();
        let ctx = home.ctx(&git);
        close_task_session(&ctx, "job1").unwrap().unwrap();
        set_task_prefix(&ctx, "job1", Some("pay")).unwrap().unwrap();
        create_task(&ctx, "job3", &[]).unwrap().unwrap();
        let records = raw_records(&home);
        assert_eq!(task_row(&records, "job1").get("prefix"), Some(&JValue::Str("pay".into())));
        assert_eq!(task_row(&records, "job2").get("prefix"), Some(&JValue::Str("acc".into())));
        assert_eq!(task_row(&records, "job2").get("pid"), Some(&JValue::Int(222)));
        assert!(session_of(&home, "job3").is_empty() && task_row(&records, "job3").get("session").is_none());
        assert_eq!(match records.get("leases") { Some(JValue::Arr(rows)) => rows[0].get("slot"), _ => None }, Some(&JValue::Str("work/A_1".into())));
        assert_eq!(pm_pycompat::pyjson::dumps(records.get("future_top_level").unwrap(), pm_pycompat::pyjson::JsonLayout::OneLine), r#"{"x": 1}"#);
        let before = std::fs::read(leases_file(&home.home)).unwrap();
        add_task_todo(&ctx, "job1", "일").unwrap().unwrap();
        assert_eq!(std::fs::read(leases_file(&home.home)).unwrap(), before);
        assert_eq!(crate::task_store::read_task_todos(&home.home, "job2").unwrap(), Vec::<JValue>::new(), "다른 task 의 할 일이 섞였다");
    }

    /// Python `test_create_task_rejects_unsafe_name_before_writes`·`test_set_task_prefix_validates_task_name_before_write`·
    /// `test_task_todo_entries_validate_name_before_touching_disk`·`test_end_task_rejects_unsafe_name_before_writes`: 이름을 받는
    /// 진입점은 디스크와 기록에 닿기 전에 `InvalidTaskName` 으로 멈춘다(그 이름의 leased 슬롯도 반납하지 않는다).
    #[test]
    fn unsafe_task_names_are_refused_before_any_write() {
        let home = PoolHome::new();
        home.seed(&[lease("work/A_1", "A", "../evil", "leased")]);
        let before = std::fs::read(leases_file(&home.home)).unwrap();
        let git = FakeGit::new();
        let ctx = home.ctx(&git);
        let name_refusal = |error: SlotOpError| refusal(error).type_name();
        assert_eq!(name_refusal(create_task(&ctx, "../escape", &[]).unwrap_err()), "InvalidTaskName");
        assert_eq!(name_refusal(set_task_prefix(&ctx, "../evil", Some("pay")).unwrap_err()), "InvalidTaskName");
        assert_eq!(name_refusal(add_task_todo(&ctx, "../evil", "x").unwrap_err()), "InvalidTaskName");
        assert_eq!(name_refusal(close_task_todo(&ctx, "../evil", 1).unwrap_err()), "InvalidTaskName");
        assert_eq!(crate::task_store::read_task_todos(&home.home, "../evil").unwrap_err().kind, "InvalidTaskName");
        for bad in ["../evil", "/abs/x", "a/b", "  "] {
            assert_eq!(name_refusal(end_task(&ctx, bad).unwrap_err()), "InvalidTaskName", "{bad}");
        }
        assert!(!tasks_dir(&home.home).exists());
        assert_eq!(std::fs::read(leases_file(&home.home)).unwrap(), before);
        assert!(git.calls.borrow().is_empty());
    }

    /// Python `test_create_task_blocks_while_lease_lock_is_held`: `create_task` 는 대여 기록 잠금을 스스로 잡는다. 잠금을 쥔 동안 다른
    /// 스레드의 호출은 끝나지 않고, 놓으면 끝난다.
    #[test]
    fn create_task_waits_for_lease_lock_holder() {
        let home = PoolHome::new();
        template(&home);
        let root = home.root().to_path_buf();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let (worker, finished_while_locked) = with_lease_lock(&home.home, || {
            let worker = std::thread::spawn(move || {
                let other = crate::paths::home_at(&root, None, None).unwrap();
                let env = crate::env::Env::from_pairs(Vec::<(&str, &str)>::new());
                let (out, _memory) = crate::board_git::testhome::captured();
                let git = FakeGit::new();
                let ctx = Ctx { home: other, cwd: &root, env: &env, git: &git, out: &out, clock: &crate::worktree_git::slot_fixture::FIXED_CLOCK };
                let created = create_task(&ctx, "job1", &[]).map(|task| task.is_some());
                done_tx.send(()).unwrap();
                created.map_err(|error| error.to_string())
            });
            let finished = done_rx.recv_timeout(std::time::Duration::from_millis(300)).is_ok();
            Ok((worker, finished))
        })
        .unwrap();
        let outcome = worker.join().unwrap();
        assert!(!finished_while_locked, "잠금을 쥐고 있는데 create_task 가 끝났다");
        assert_eq!(outcome, Ok(true));
        assert!(find_task(&home.home, "job1").unwrap().is_some());
    }

    /// Python `test_end_task_no_descriptor_folder_graceful`: task 폴더 없이 행만 있으면 옮기지 않고 반납·행 지우기만 한다.
    #[test]
    fn end_task_without_task_folder_releases_and_drops_row() {
        let home = PoolHome::new();
        seed_tasks(&home, &[("job", "")]);
        home.seed(&[lease("work/A_1", "A", "job", "leased")]);
        let git = FakeGit::new();
        let result = end_task(&home.ctx(&git), "job").unwrap();
        assert_eq!((result.moved_from, result.moved_to, result.released), (None, None, vec!["work/A_1".to_string()]));
        assert_eq!(find_task(&home.home, "job").unwrap(), None);
        assert_eq!(home.lease("work/A_1").unwrap().state, "idle");
        assert!(!tasks_dir(&home.home).join("_ended").exists());
    }

    /// Python `test_reopen_task_rejects_overlapping_task_name_archive`: `job` 의 후보는 `job-<날짜>` 꼴만이라 `job-20260827-20260827`
    /// 은 `job` 으로 되살리지 않고(자동·이름 지정 모두), `job-20260827` 으로는 되살린다.
    #[test]
    fn reopen_task_rejects_overlapping_task_name_archive() {
        let home = PoolHome::new();
        let archive = tasks_dir(&home.home).join("_ended/job-20260827-20260827");
        std::fs::create_dir_all(&archive).unwrap();
        std::fs::write(archive.join("pm_state.md"), "archive for task job-20260827").unwrap();
        let git = FakeGit::new();
        let ctx = home.ctx(&git);
        assert_eq!(task_archive_candidates(&home.home, "job").unwrap(), Vec::<PathBuf>::new());
        for selected in [None, Some("job-20260827-20260827")] {
            assert_eq!(refusal(reopen_task(&ctx, "job", selected).unwrap_err()).type_name(), "TaskReopenRefused");
            assert!(archive.exists() && !task_dir(&home.home, "job").exists());
            assert!(!leases_file(&home.home).exists(), "기록을 만들지 않는다");
        }
        assert_eq!(task_archive_candidates(&home.home, "job-20260827").unwrap(), [archive.clone()]);
        let result = reopen_task(&ctx, "job-20260827", None).unwrap();
        assert_eq!(result.moved_from, archive);
        assert_eq!(std::fs::read_to_string(task_pm_state_file(&home.home, "job-20260827")).unwrap(), "archive for task job-20260827");
    }

    /// Windows(설계 15장): 다른 프로세스처럼 지우기 공유 없이 연 파일이 든 task 폴더는 이름을 바꾸지 못한다. `end_task` 는 엔진 오류이고
    /// 기록·폴더가 그대로다(D5).
    #[cfg(windows)]
    #[test]
    fn end_task_open_file_in_task_folder_changes_nothing() {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ_WRITE: u32 = 0x1 | 0x2;
        let home = ended_home();
        let before = std::fs::read(leases_file(&home.home)).unwrap();
        let held = std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ_WRITE).open(task_pm_state_file(&home.home, "t1")).unwrap();
        let git = FakeGit::new();
        let error = end_task(&home.ctx(&git), "t1").unwrap_err();
        drop(held);
        assert!(error.engine_error().is_some(), "{error}");
        assert_eq!(std::fs::read(leases_file(&home.home)).unwrap(), before);
        assert_eq!(std::fs::read_to_string(task_pm_state_file(&home.home, "t1")).unwrap(), "state");
        assert!(!tasks_dir(&home.home).join("_ended").exists());
    }

    /// Windows: Python `test_reopen_task_initial_rename_failure_keeps_archive_and_records` — 보관 폴더 안 파일이 열려 있으면 이름 바꾸기가
    /// 실패하고 보관 폴더·기록이 그대로다(Linux 에서는 권한 없이 이 실패를 만들 수 없다).
    #[cfg(windows)]
    #[test]
    fn reopen_task_initial_rename_failure_keeps_archive_and_records() {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ_WRITE: u32 = 0x1 | 0x2;
        let home = PoolHome::new();
        let archive = tasks_dir(&home.home).join("_ended/job-20261201");
        std::fs::create_dir_all(&archive).unwrap();
        std::fs::write(archive.join("pm_state.md"), "old").unwrap();
        let held = std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ_WRITE).open(archive.join("pm_state.md")).unwrap();
        let git = FakeGit::new();
        let error = refusal(reopen_task(&home.ctx(&git), "job", None).unwrap_err());
        drop(held);
        assert!(error.to_string().contains("archive rename 실패"), "{error}");
        assert!(archive.exists() && !task_dir(&home.home, "job").exists());
        assert!(!leases_file(&home.home).exists());
    }

    // ── bind_task (R5-04, Python `test_worktree_pool.py`·`test_worktree_pool_package.py`·`test_pm_config_task_new.py` 의 몫) ──

    fn bound(home: &PoolHome, git: &FakeGit, name: &str, session: &str, force: bool) -> Result<BindOutcome, BindRefusal> {
        bind_task(&home.ctx(git), name, &pm_claim(name, session), &[], force).unwrap()
    }

    /// K4: 핸드오프 종료 기록은 session 을 비우고 닫은 차수를 쓴다. `task close` 와 같은 세션의 다른 task 닫기는 닫은 차수를 건드리지 않고,
    /// `bind_task` 로 다시 연 행(재개·강제)에는 닫은 차수가 남지 않는다.
    #[test]
    fn closed_session_written_by_handoff_close_and_cleared_by_bind() {
        let home = PoolHome::new();
        template(&home);
        let git = FakeGit::new();
        let ctx = home.ctx(&git);
        for name in ["a", "b", "c"] {
            std::fs::create_dir_all(task_dir(&home.home, name)).unwrap();
            std::fs::write(task_pm_state_file(&home.home, name), "state").unwrap();
        }
        seed_tasks(&home, &[("a", "s1"), ("b", "s2"), ("c", "s3")]);
        let closed = close_task_session_after_handoff(&ctx, "a", 4).unwrap().unwrap();
        assert_eq!((session_of(&home, "a").as_str(), closed.closed_session), ("", Some(4)));
        assert_eq!(close_task_session_after_handoff(&ctx, "none", 1).unwrap(), None);
        close_task_session_after_handoff(&ctx, "b", 2).unwrap();
        assert_eq!(close_task_session(&ctx, "b").unwrap().unwrap().closed_session, Some(2));
        let resumed = bound(&home, &git, "a", "s9", false).unwrap();
        assert_eq!((resumed.action, resumed.task.closed_session), (TaskAction::Resumed, None));
        // 같은 세션 s9 로 b 를 열면 a 는 닫히지만(같은 세션 닫기) 닫은 차수는 쓰지 않는다.
        close_task_session_after_handoff(&ctx, "c", 6).unwrap();
        let switched = bound(&home, &git, "b", "s9", false).unwrap();
        assert_eq!((switched.switched.clone(), switched.task.closed_session), (vec!["a".to_string()], None));
        let rows = tasks(&home);
        let row = |name: &str| rows.iter().find(|task| task.name == name).unwrap().clone();
        assert_eq!((session_of(&home, "a").as_str(), row("a").closed_session), ("", None));
        assert_eq!(row("c").closed_session, Some(6));
        // 다른 세션이 연 행을 강제로 열어도 닫은 차수가 남지 않는다.
        seed_tasks(&home, &[("a", "s7")]);
        edit_records(&home.home, |records| Ok(records.tasks[0].closed_session = Some(3))).unwrap();
        let forced = bound(&home, &git, "a", "s8", true).unwrap();
        assert_eq!((forced.forced, forced.task.closed_session), (true, None));
        assert_eq!(tasks(&home)[0].closed_session, None);
    }

    /// `test_bind_task_creates_new_record_with_zero_workspaces` — 새 task 는 행과 pm_state 를 함께 만들고 슬롯을 빌리지 않는다.
    #[test]
    fn bind_task_creates_new_record_with_zero_workspaces() {
        let home = PoolHome::new();
        template(&home);
        let git = FakeGit::new();
        let outcome = bound(&home, &git, "newjob", "s-test", false).unwrap();
        assert_eq!((outcome.action, session_of(&home, "newjob").as_str(), outcome.task.prefix.clone()), (TaskAction::Created, "s-test", None));
        assert_eq!((outcome.forced, outcome.switched), (false, Vec::<String>::new()));
        assert_eq!(tasks(&home), vec![outcome.task]);
        let state = std::fs::read_to_string(task_pm_state_file(&home.home, "newjob")).unwrap();
        assert!(state.contains(pm_core::identity_args::TASK_PM_STATE_EMPTY_MARKER) && !state.contains("{{DATE}}"), "{state}");
        assert!(home.leases().is_empty() && git.calls.borrow().is_empty());
    }

    /// `test_bind_task_rejects_corrupt_tasks_collection_without_rewrite` — 깨진 tasks 는 엔진 오류이고 원본 바이트·task 폴더가 그대로다.
    #[test]
    fn bind_task_rejects_corrupt_tasks_collection_without_rewrite() {
        let home = PoolHome::new();
        template(&home);
        let payload = "{\"leases\":[],\"tasks\":\"broken\"}\n";
        std::fs::write(leases_file(&home.home), payload).unwrap();
        let git = FakeGit::new();
        let error = bind_task(&home.ctx(&git), "newjob", &pm_claim("newjob", "s-test"), &[], false).unwrap_err();
        assert!(error.engine_error().is_some_and(|error| error.detail.contains("tasks 가 배열이 아니다")), "{error}");
        assert_eq!(std::fs::read_to_string(leases_file(&home.home)).unwrap(), payload);
        assert!(!task_dir(&home.home, "newjob").exists());
    }

    /// `test_bind_task_refuses_archived_identity_without_creating_state` — 보관 폴더가 있는 이름은 거절이고 아무것도 만들지 않는다.
    #[test]
    fn bind_task_refuses_archived_identity_without_creating_state() {
        let home = PoolHome::new();
        template(&home);
        let archive = tasks_dir(&home.home).join("_ended/job-20260827");
        std::fs::create_dir_all(&archive).unwrap();
        std::fs::write(archive.join("pm_state.md"), "old-state").unwrap();
        let git = FakeGit::new();
        let BindRefusal::Archived(archived) = bound(&home, &git, "job", "s-test", false).unwrap_err() else { panic!() };
        assert_eq!(archived.archives, vec![archive.clone()]);
        assert!(tasks(&home).is_empty() && !task_dir(&home.home, "job").exists());
        assert_eq!(std::fs::read_to_string(archive.join("pm_state.md")).unwrap(), "old-state");
    }

    /// `test_bind_task_open_record_refuses_second_entry` — 다른 세션이 연 task 는 `--force` 없이 거절(쓰기 없음), 같은 세션은 재개다.
    #[test]
    fn bind_task_open_record_refuses_second_entry() {
        let home = PoolHome::new();
        template(&home);
        let git = FakeGit::new();
        bound(&home, &git, "job", "s-A", false).unwrap();
        let before = std::fs::read(leases_file(&home.home)).unwrap();
        let BindRefusal::Elsewhere(elsewhere) = bound(&home, &git, "job", "s-B", false).unwrap_err() else { panic!() };
        assert_eq!((elsewhere.name.as_str(), elsewhere.started.as_str()), ("job", "2026-12-10T00:00:00+00:00"));
        assert_eq!(std::fs::read(leases_file(&home.home)).unwrap(), before);
        assert_eq!(bound(&home, &git, "job", "s-A", false).unwrap().action, TaskAction::Resumed);
    }

    /// `test_bind_task_closed_record_resumes` — 닫힌 행은 이 세션으로 재개하고 접두를 그대로 둔다.
    #[test]
    fn bind_task_closed_record_resumes() {
        let home = PoolHome::new();
        template(&home);
        let git = FakeGit::new();
        create_task(&home.ctx(&git), "job", &[]).unwrap();
        set_task_prefix(&home.ctx(&git), "job", Some("JB")).unwrap();
        let outcome = bound(&home, &git, "job", "s-test", false).unwrap();
        assert_eq!((outcome.action, session_of(&home, "job").as_str(), outcome.task.prefix.as_deref()), (TaskAction::Resumed, "s-test", Some("JB")));
    }

    /// `test_close_task_session_then_bind_resumes_clean` — 종료 기록 뒤 다른 세션도 거절 없이 재개한다.
    #[test]
    fn close_task_session_then_bind_resumes_clean() {
        let home = PoolHome::new();
        template(&home);
        let git = FakeGit::new();
        bound(&home, &git, "job1", "s-test", false).unwrap();
        close_task_session(&home.ctx(&git), "job1").unwrap().unwrap();
        let outcome = bound(&home, &git, "job1", "s-other", false).unwrap();
        assert_eq!((outcome.action, outcome.forced), (TaskAction::Resumed, false));
    }

    /// `test_task_new_then_bind_task_is_clean_resume` — `task new` 가 만든 닫힌 행은 첫 bootstrap 이 재개하고 pm_state 를 다시 쓰지 않는다.
    #[test]
    fn task_new_then_bind_task_is_clean_resume() {
        let home = PoolHome::new();
        template(&home);
        let git = FakeGit::new();
        create_task(&home.ctx(&git), "job", &[]).unwrap();
        let state = std::fs::read(task_pm_state_file(&home.home, "job")).unwrap();
        assert_eq!(bound(&home, &git, "job", "s-test", false).unwrap().action, TaskAction::Resumed);
        assert_eq!(std::fs::read(task_pm_state_file(&home.home, "job")).unwrap(), state);
    }

    /// `test_bind_task_rejects_unsafe_name_in_engine`(펼침 15) — 부적합 이름은 쓰기 전 거절, tasks 폴더를 만들지 않는다. 빈 세션도 거절.
    #[test]
    fn bind_task_rejects_unsafe_name_in_engine() {
        let home = PoolHome::new();
        template(&home);
        let git = FakeGit::new();
        let bad = ["../evil", "/abs", "", ".", "..", ".hidden", "a/b", "a\\b", "a b", "a\tb", " lead", "trail ", "a(b", "a)b", "job (x)"];
        for name in bad {
            let error = bind_task(&home.ctx(&git), name, &pm_claim(name, "s-test"), &[], false).unwrap_err();
            assert_eq!(error.refusal().map(SlotRefusal::type_name), Some("InvalidTaskName"), "{name:?}");
        }
        let error = bind_task(&home.ctx(&git), "job", &pm_claim("job", ""), &[], false).unwrap_err();
        assert_eq!(error.refusal().map(SlotRefusal::type_name), Some("값 오류"));
        assert!(tasks(&home).is_empty() && !tasks_dir(&home.home).exists());
    }

    /// `test_bind_task_rejects_reserved_pattern_when_repos_given` — 등록 저장소의 `<repo>_<N>` 는 거절, 미등록 꼴은 받는다.
    #[test]
    fn bind_task_rejects_reserved_pattern_when_repos_given() {
        let home = PoolHome::new();
        template(&home);
        let git = FakeGit::new();
        let repos = ["project_manager".to_string()];
        let error = bind_task(&home.ctx(&git), "project_manager_1", &pm_claim("project_manager_1", "s-test"), &repos, false).unwrap_err();
        assert_eq!(error.refusal().map(SlotRefusal::type_name), Some("InvalidTaskName"));
        assert_eq!(bind_task(&home.ctx(&git), "retail_2", &pm_claim("retail_2", "s-test"), &repos, false).unwrap().unwrap().task.name, "retail_2");
    }

    /// `test_end_task_archive_move_serializes_bind_task`(바꿔 옮김) — bind 는 대여 기록 잠금 한 구간이라 다른 쪽이 잠금을 쥔 동안
    /// (task 종료의 이름 바꾸기·기록 쓰기 구간) 끝나지 않고, 잠금이 풀린 뒤 그 상태로 판정한다.
    #[test]
    fn end_task_archive_move_serializes_bind_task() {
        let home = PoolHome::new();
        template(&home);
        let git = FakeGit::new();
        bound(&home, &git, "job", "s-test", false).unwrap();
        close_task_session(&home.ctx(&git), "job").unwrap();
        let root = home.root().to_path_buf();
        let (entered, done) = (std::sync::mpsc::channel::<()>(), std::sync::mpsc::channel::<bool>());
        with_lease_lock(&home.home, || {
            let root = root.clone();
            let tx = done.0.clone();
            let enter = entered.0.clone();
            std::thread::spawn(move || {
                let home = crate::paths::home_at(&root, None, None).unwrap();
                let env = crate::env::Env::from_pairs(Vec::<(&str, &str)>::new());
                let (out, _) = crate::board_git::testhome::captured();
                let git = FakeGit::new();
                let ctx = Ctx { home, cwd: &root, env: &env, git: &git, out: &out, clock: &crate::worktree_git::slot_fixture::FIXED_CLOCK };
                enter.send(()).unwrap();
                let outcome = bind_task(&ctx, "job", &pm_claim("job", "s-two"), &[], false).unwrap();
                tx.send(outcome.is_err()).unwrap();
            });
            entered.1.recv().unwrap();
            assert!(done.1.recv_timeout(std::time::Duration::from_millis(300)).is_err(), "잠금을 쥔 동안 bind 가 끝났다");
            std::fs::remove_dir_all(task_dir(&home.home, "job")).unwrap();
            let before = read_records(&home.home).map_err(EngineError::from)?;
            let mut records = before.clone();
            records.tasks.retain(|task| task.name != "job");
            records.write_changes(&home.home, &before)?;
            Ok(())
        })
        .unwrap();
        // 잠금이 풀린 뒤 bind 는 행이 없어진 상태로 판정해 새로 만든다(거절 아님).
        assert!(!done.1.recv_timeout(std::time::Duration::from_secs(10)).unwrap());
        assert_eq!((tasks(&home).len(), session_of(&home, "job").as_str()), (1, "s-two"));
    }

    /// `test_end_task_no_owned_slots_still_ends` — 보유 슬롯 0 이어도 행을 지우고 서술 폴더를 옮긴다.
    #[test]
    fn end_task_no_owned_slots_still_ends() {
        let home = PoolHome::new();
        template(&home);
        let git = FakeGit::new();
        bound(&home, &git, "job", "s-test", false).unwrap();
        close_task_session(&home.ctx(&git), "job").unwrap();
        let result = end_task(&home.ctx(&git), "job").unwrap();
        assert!(result.released.is_empty() && result.moved_to.as_deref().is_some_and(Path::exists));
        assert!(tasks(&home).is_empty());
    }

    /// `test_two_home_records_and_todo_isolation` — 두 홈의 task 행·할 일은 서로 닿지 않는다.
    #[test]
    fn two_home_records_and_todo_isolation() {
        let (first, second) = (PoolHome::new(), PoolHome::new());
        template(&first);
        template(&second);
        let git = FakeGit::new();
        bound(&first, &git, "job", "s-a", false).unwrap();
        add_task_todo(&first.ctx(&git), "job", "첫 홈 할 일").unwrap();
        assert!(tasks(&second).is_empty());
        bound(&second, &git, "job", "s-b", false).unwrap();
        assert_eq!(session_of(&first, "job"), "s-a");
        assert!(crate::task_store::read_task_todos(&second.home, "job").unwrap().is_empty());
        assert_eq!(crate::task_store::read_task_todos(&first.home, "job").unwrap().len(), 1);
    }

    /// N04 — 계획 뒤 다른 세션이 행을 열면 잠금 안 다시 판정이 거절(쓰기 없음). `force` 면 이어받고, 같은
    /// 세션이 연 다른 task 는 같은 쓰기에서 닫는다(이름 순 `switched`). pm_state 가 없는 재개는 거절이다(D4).
    #[test]
    fn bind_rechecks_the_row_under_the_lock() {
        let home = PoolHome::new();
        template(&home);
        let git = FakeGit::new();
        seed_tasks(&home, &[("job", ""), ("b-old", "s-A"), ("a-old", " s-A ")]);
        std::fs::create_dir_all(task_dir(&home.home, "job")).unwrap();
        assert!(matches!(bound(&home, &git, "job", "s-A", false), Err(BindRefusal::PmStateMissing(_))));
        assert_eq!(session_of(&home, "b-old"), "s-A", "거절은 쓰지 않는다");
        std::fs::write(task_pm_state_file(&home.home, "job"), "state").unwrap();
        // 다른 세션이 그 사이 열었다.
        seed_tasks(&home, &[("job", "s-other"), ("b-old", "s-A"), ("a-old", " s-A ")]);
        let before = std::fs::read(leases_file(&home.home)).unwrap();
        assert!(matches!(bound(&home, &git, "job", "s-A", false), Err(BindRefusal::Elsewhere(_))));
        assert_eq!(std::fs::read(leases_file(&home.home)).unwrap(), before);
        let outcome = bound(&home, &git, "job", "s-A", true).unwrap();
        assert!(outcome.forced);
        assert_eq!(outcome.switched, ["a-old", "b-old"]);
        let sessions: Vec<String> = ["job", "b-old", "a-old"].iter().map(|task| session_of(&home, task)).collect();
        assert_eq!(sessions, ["s-A", "", ""]);
    }
}
