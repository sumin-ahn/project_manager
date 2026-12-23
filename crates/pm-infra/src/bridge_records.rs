//! 다리의 board 기록 올리기(`share_board_records`)와 클론 단계의 기록 항목(R9-03, B22~B33) — v1.10 이 남긴 `.local` 기록의 옛 꼴을 v2 꼴로 바꾼다. v2.1.0 에서 다리와 함께 지운다.
//!
//! 항목마다 자기 옛 꼴이 없으면 아무것도 쓰지 않는다(새 홈과 두 번째 실행에서 바뀐 파일·백업·잠금 파일 0). 잠금 없이 먼저 읽어 바꿀 것이
//! 있을 때만 잠금을 쥐고 다시 읽어 바꾼다. 바꾸는 파일은 먼저 실행의 백업 뿌리에
//! 복사하고 원자 교체로 쓴다. 바꾸지 않는 줄·행·항목은 바이트 그대로다. 기록마다 그 기록 모듈의 잠금 안에서 읽고 쓰며 한 번에 잠금 하나만
//! 쥔다. 읽기·쓰기·백업 실패는 엔진 오류이고 앞 항목 결과는 남는다(다음 실행이 남은 것만 한다). 객체가 아닌 행과 이 항목들이 다루지
//! 않는 손상은 건드리지 않고 그 기록을 읽는 명령의 엔진 오류로 남긴다.

use crate::board_git;
use crate::bridge::CloneReport;
use crate::clock::{iso_utc_auto, now_utc, today_local};
use crate::codex_observation::{audit_paths, observation_dir, replace_observation_file, with_observation_lock, OBSERVATION_FILE_NAME};
use crate::ctx::Ctx;
use crate::delegate_copy_store::{pm_home_root, replace_record, sorted_row, with_record_lock};
use crate::delegate_records::{check_row, record_path};
use crate::fs::{force_unlink, is_absent, is_dir, read_bytes, read_text, FsError};
use crate::install_files::{backup_before_inplace_edit, DestRoot};
use crate::paths::{areas_file, display, leases_file, log_file, slot_path, task_pm_state_file, task_todo_file, tasks_dir, tickets_dir};
use crate::pool_store::{read_records_raw, read_tasks, with_lease_lock, write_records_raw};
use crate::random::uuid4_hex;
use crate::record_push::{changed_paths, has_unsent, push_record, Place, Planned};
use crate::regression::{classify_core_record, CoreRecord};
use crate::review_rounds::{read_records_raw as read_round_records_raw, round_record_lock, round_record_path, write_records};
use crate::ticket_store::{canonical_ticket_id, sorted_glob, ticket_files};
use crate::task_store::{ensure_task_pm_state, with_task_todo_lock, write_todo_doc_at, ENDED_DIR_NAME};
use pm_core::bridge_rules::{
    convert_round_records, merge_old_round_records, old_row_cluster, rust_unreadable_json_line, RoundNotes, BRIDGE_CLOSE_REASON,
};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::handoff_text::update_session_window;
use pm_core::session_history::task_log_highest_session;
use pm_core::task_rules::todo_created_at;
use pm_pycompat::pyfmt::{py_repr_str, py_splitlines, py_strip};
use pm_pycompat::pyjson::{dumps, loads, py_str_value, JValue, JsonLayout};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// 대여 기록의 옛 칸(B22) — 대여 행과 task 행.
const OLD_LEASE_KEYS: [&str; 2] = ["branch", "pid"];
const OLD_TASK_KEYS: [&str; 4] = ["open", "pid", "todos", "session"];
const CLOSED_SESSION_KEY: &str = "closed_session";
/// B25 가 핸드오프의 세션 구간 고치기를 미리 돌려 볼 때의 차수와 요약(쓰지 않는다).
const WINDOW_CHECK_SESSION: u64 = 1;
const WINDOW_CHECK_SUMMARY: &str = "다리 확인";
/// Rust 가 읽는 회귀 기록 이름(B26): 단일 기록과 작업공간 기록 `regression-workspace-<64자 16진>.json`.
const SINGLE_REGRESSION_NAME: &str = "regression.json";
const WORKSPACE_REGRESSION_HEAD: &str = "regression-workspace-";
const WORKSPACE_REGRESSION_TAIL: &str = ".json";
const WORKSPACE_KEY_LENGTH: usize = 64;
/// 슬롯 안 옛 리뷰 라운드 기록 자리(B28).
const SLOT_ROUND_RECORD_PARTS: [&str; 3] = [".project_manager", ".local", "review_rounds.json"];
const TODO_FILE_NAME: &str = "todo.json";

fn engine(error: impl Into<EngineError>) -> PmError {
    PmError::Engine(error.into())
}

/// 링크를 따라가지 않고 있는가.
fn exists(path: &Path) -> Result<bool, PmError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if is_absent(&error) => Ok(false),
        Err(error) => Err(engine(FsError::io(error, path))),
    }
}

/// 한 실행의 기록 항목이 함께 쓰는 것 — 고정한 홈 뿌리, 백업 뿌리, 다리 시각.
struct Run<'a> {
    ctx: &'a Ctx<'a>,
    root: DestRoot,
    backup_root: &'a str,
    at: String,
}

impl Run<'_> {
    /// 홈 뿌리 기준 `/` 경로. 홈 밖 자리는 엔진 오류(백업 자리를 홈 안에 둔다).
    fn rel(&self, path: &Path) -> Result<String, PmError> {
        let relative = path
            .strip_prefix(&self.ctx.home.root)
            .map_err(|_| engine(EngineError::new("실행 오류", format!("다리가 고칠 기록이 홈 밖에 있다: {}", display(path)))))?;
        Ok(relative.components().map(|part| part.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/"))
    }

    /// 바꾸기 전 백업 — 실제 백업 자리(홈 기준).
    fn backup(&self, path: &Path) -> Result<String, PmError> {
        let rel = self.rel(path)?;
        let written = backup_before_inplace_edit(&self.root, &[rel], Some(self.backup_root), &Default::default()).map_err(engine)?;
        Ok(written.into_iter().next().map(|(_, target)| target).unwrap_or_default())
    }
}

/// C6 뒤의 기록 항목 B22~B33. `v1_clone` 은 C1 앞 local.conf 에 v1 표지 키가 있었는가, `backup_root` 는 실행의 백업 뿌리(홈 기준).
pub(crate) fn clone_records(ctx: &Ctx, v1_clone: bool, backup_root: &str, report: &mut CloneReport) -> Result<(), PmError> {
    let run = Run { ctx, root: DestRoot::pin(&ctx.home.root).map_err(engine)?, backup_root, at: now_utc(ctx.clock) };
    let tasks = lease_record(&run, v1_clone, report)?;
    pm_states(&run, &tasks, report)?;
    broken_regression_records(&run, report)?;
    delegate_record(&run, report)?;
    old_round_records(&run, report)?;
    round_record_shapes(&run, report)?;
    observation_lines(&run, report)?;
    todo_created(&run, &tasks, report)?;
    Ok(())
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
/// 올린 뒤에 옛 초안 폴더를 비운다. 올릴 것이 없으면 원격에 가지 않는다. 올리지 못하면 아무것도 바뀌지 않는다.
pub(crate) fn share_board_records(ctx: &Ctx) -> Result<Vec<String>, PmError> {
    let tickets = tickets_dir(&ctx.home);
    let split = board_git::enabled(&ctx.home, ctx.env)?;
    let drafts = old_drafts(&ctx.home)?;
    let old_folder = tickets.join(OLD_DRAFTS_DIR);
    // board 를 떼지 않은 홈은 사용자의 저장소라 기록 자리만 본다.
    let among = [tickets.clone(), areas_file(&ctx.home)?];
    let mut held = changed_paths(ctx, Place::Board, (!split).then_some(&among[..]))?;
    held.retain(|path| !path.starts_with(&old_folder));
    if drafts.is_empty() && held.is_empty() && !(split && has_unsent(ctx, Place::Board)?) {
        return Ok(Vec::new());
    }
    let mut shared: Vec<(PathBuf, Vec<u8>)> = Vec::new();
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
            if edits.read(&place)?.is_some_and(|there| there != bytes) {
                others.push(place.clone());
            }
            if let Some(other) = others.first() {
                return Err(PmError::Reject(format!(
                    "[중단] 옛 초안과 번호가 같은 티켓이 있다: {}, {}. 옛 초안의 파일 이름과 `id:` 를 안 쓴 번호로 바꾼 뒤 다시 돌린다",
                    display(draft),
                    display(other)
                )));
            }
            edits.write(&place, bytes.clone())?;
            shared.push((place, bytes));
        }
        if split {
            let ignore = ctx.home.board_root.join(".gitignore");
            if let Some(text) = edits.read_text(&ignore)?.filter(|text| text.contains(OLD_DRAFTS_IGNORE)) {
                let rest = text.replace(OLD_DRAFTS_IGNORE, "");
                if rest.trim().is_empty() { edits.remove(&ignore)? } else { edits.write_text(&ignore, &rest)? }
            }
        }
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
    if exists(&old_folder)? && std::fs::read_dir(&old_folder).map_err(|error| engine(FsError::io(error, &old_folder)))?.next().is_none() {
        std::fs::remove_dir(&old_folder).map_err(|error| engine(FsError::io(error, &old_folder)))?;
    }
    Ok(lines)
}

// ── B22·B23 대여 기록 ──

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

/// v1 클론의 닫힌 task 행에 log 최고 차수를 닫은 차수로 넣는다(B23). 넣은 (이름, 차수).
fn fill_closed_sessions(top: &mut [(String, JValue)], log: Option<&str>) -> Result<Vec<(String, u64)>, PmError> {
    let mut filled = Vec::new();
    let Some(log) = log else { return Ok(filled) };
    for fields in object_rows(top, "tasks") {
        let get = |key: &str| fields.iter().find(|(name, _)| name == key).map(|(_, value)| value);
        let closed = matches!(get("session"), Some(JValue::Str(session)) if session.is_empty()) && get(CLOSED_SESSION_KEY).is_none();
        let Some(JValue::Str(name)) = get("name").cloned() else { continue };
        if !closed {
            continue;
        }
        let Some(number) = task_log_highest_session(log, &name)? else { continue };
        let at = fields.iter().position(|(key, _)| key == "started").map_or(fields.len(), |index| index + 1);
        fields.insert(at, (CLOSED_SESSION_KEY.to_string(), JValue::Int(i128::from(number))));
        filled.push((name, number));
    }
    Ok(filled)
}

/// B22(옛 칸 지움)와 B23(v1 클론의 닫은 차수). 등록 task 이름을 돌려준다(뒤 항목이 쓴다).
fn lease_record(run: &Run, v1_clone: bool, report: &mut CloneReport) -> Result<Vec<String>, PmError> {
    let home = &run.ctx.home;
    if !exists(&leases_file(home))? {
        return Ok(Vec::new());
    }
    let log = if v1_clone {
        match read_text(&log_file(home)) {
            Ok(text) => Some(text),
            Err(FsError::Io { error, .. }) if is_absent(&error) => None,
            Err(error) => return Err(engine(error)),
        }
    } else {
        None
    };
    let mut probe = read_records_raw(home).map_err(EngineError::from).map_err(engine)?;
    if lease_changes(&mut probe, log.as_deref())?.is_none() {
        return Ok(read_tasks(home).map_err(EngineError::from).map_err(engine)?.into_iter().map(|task| task.name).collect());
    }
    with_lease_lock(home, || {
        let mut top = read_records_raw(home).map_err(EngineError::from)?;
        if let Some(LeaseChanges { leases, tasks, filled }) = lease_changes(&mut top, log.as_deref())? {
            let backup = run.backup(&leases_file(home))?;
            write_records_raw(home, &top)?;
            if leases + tasks > 0 {
                report.changed.push(format!("  [클론] 대여 기록 옛 칸 지움: 대여 {leases}행, task {tasks}행 (백업: {backup})"));
            }
            for (name, number) in &filled {
                report.changed.push(format!("  [클론] 닫은 차수 채움: {name}={number}"));
            }
        }
        Ok(read_tasks(home).map_err(EngineError::from)?.into_iter().map(|task| task.name).collect())
    })
}

/// B22·B23 을 적용한 결과 — 옛 칸을 지운 대여 행 수, task 행 수, 채운 (이름, 닫은 차수).
struct LeaseChanges {
    leases: usize,
    tasks: usize,
    filled: Vec<(String, u64)>,
}

/// 대여 기록에 B22·B23 을 적용한다. 바꾼 것이 없으면 None.
fn lease_changes(top: &mut [(String, JValue)], log: Option<&str>) -> Result<Option<LeaseChanges>, PmError> {
    let leases = object_rows(top, "leases").into_iter().map(|fields| drop_keys(fields, &OLD_LEASE_KEYS)).filter(|dropped| *dropped).count();
    // 닫은 차수 채우기는 옛 `session` 칸으로 닫힌 task 를 안다. 채운 뒤에 그 칸을 지운다.
    let filled = fill_closed_sessions(top, log)?;
    let tasks = object_rows(top, "tasks").into_iter().map(|fields| drop_keys(fields, &OLD_TASK_KEYS)).filter(|dropped| *dropped).count();
    Ok((leases + tasks > 0 || !filled.is_empty()).then_some(LeaseChanges { leases, tasks, filled }))
}

// ── B24·B25 pm_state ──

/// B24(없으면 틀에서 만듦)와 B25(핸드오프가 읽지 못하는 세션 구간이면 알림, 쓰지 않음).
fn pm_states(run: &Run, tasks: &[String], report: &mut CloneReport) -> Result<(), PmError> {
    let home = &run.ctx.home;
    let today = today_local(run.ctx.clock)?;
    for name in tasks {
        let path = task_pm_state_file(home, name);
        if !exists(&path)? {
            ensure_task_pm_state(home, name, run.ctx.clock)?;
            report.changed.push(format!("  [클론] pm_state 만듦: {}", display(&path)));
        }
        let text = read_text(&path).map_err(engine)?;
        if let Err(error) = update_session_window(&text, WINDOW_CHECK_SESSION, &today, WINDOW_CHECK_SUMMARY) {
            report.notices.push(format!("  [알림] 핸드오프가 읽지 못하는 pm_state: {} — {}", display(&path), error.detail));
        }
    }
    Ok(())
}

// ── B26 깨진 회귀 기록 ──

/// Rust 가 읽는 회귀 기록 이름인가 — (작업공간 기록인가).
fn regression_record_kind(name: &str) -> Option<bool> {
    if name == SINGLE_REGRESSION_NAME {
        return Some(false);
    }
    let key = name.strip_prefix(WORKSPACE_REGRESSION_HEAD)?.strip_suffix(WORKSPACE_REGRESSION_TAIL)?;
    (key.len() == WORKSPACE_KEY_LENGTH && key.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())).then_some(true)
}

/// B26 — Rust 가 읽는 두 꼴의 회귀 기록 가운데 깨진 것(JSON·객체·키 모음·UTF-8)을 백업 뒤 지운다. 옛 task 이름 기록과 OS 오류는 건드리지 않는다.
fn broken_regression_records(run: &Run, report: &mut CloneReport) -> Result<(), PmError> {
    let dir = &run.ctx.home.local_dir;
    if !is_dir(dir).map_err(engine)? {
        return Ok(());
    }
    let mut names: Vec<(String, bool)> = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(|error| engine(FsError::io(error, dir)))? {
        let name = entry.map_err(|error| engine(FsError::io(error, dir)))?.file_name();
        if let Some(workspace) = name.to_str().and_then(regression_record_kind) {
            names.push((name.to_string_lossy().into_owned(), workspace));
        }
    }
    names.sort();
    for (name, workspace) in names {
        let path = dir.join(&name);
        let CoreRecord::Broken(error) = classify_core_record(&path, workspace)? else { continue };
        let backup = run.backup(&path)?;
        std::fs::remove_file(&path).map_err(|error| engine(FsError::io(error, &path)))?;
        report.changed.push(format!(
            "  [클론] 깨진 회귀 기록 지움: {name} — {} (백업: {backup}). 회귀를 다시 돌리면 새로 생긴다",
            error.detail
        ));
    }
    Ok(())
}

// ── B27 위임 기록 묶음 칸 ──

/// 줄 끝 문자를 뗀 몸통 길이(`py_splitlines` 의 줄 경계와 같은 문자).
fn line_body(piece: &str) -> &str {
    py_splitlines(piece, false).into_iter().next().unwrap_or("")
}

fn text_field<'a>(row: &'a JValue, key: &str) -> &'a str {
    row.get(key).and_then(JValue::as_str).unwrap_or("")
}

/// 묶음 칸을 넣은 행(검사를 지나면). 묶음 칸이 있거나 객체가 아니거나 티켓이 글이 아니면 None.
fn with_cluster(row: &JValue, line_number: usize) -> Result<Option<JValue>, PmError> {
    let JValue::Obj(fields) = row else { return Ok(None) };
    if fields.iter().any(|(key, _)| key == "cluster") {
        return Ok(None);
    }
    let Some(JValue::Str(ticket)) = row.get("ticket") else { return Ok(None) };
    let mut filled = fields.clone();
    filled.push(("cluster".to_string(), JValue::Str(old_row_cluster(ticket))));
    let filled = JValue::Obj(filled);
    Ok(check_row(&filled, line_number)?.is_ok().then_some(filled))
}

/// 덧붙이는 닫기 행 — 바꾼 행 사본에 놓은 시각과 사유.
fn closing_row(row: &JValue, at: &str) -> JValue {
    let mut fields = match row {
        JValue::Obj(fields) => fields.clone(),
        _ => unreachable!("바꾼 행은 객체다"),
    };
    fields.push(("abandoned_at".to_string(), JValue::Str(at.to_string())));
    fields.push(("discard_reason".to_string(), JValue::Str(BRIDGE_CLOSE_REASON.to_string())));
    JValue::Obj(fields)
}

/// B27 — 위임 기록의 묶음 칸 없는 행에 `C-<티켓>` 을 채우고, copy 별 마지막 행이 바꾼 끝나지 않은 행이면 닫는 행을 덧붙인다. UTF-8 이 아닌
/// 기록과 손상 행은 두어 읽는 쪽이 보고한다.
fn delegate_record(run: &Run, report: &mut CloneReport) -> Result<(), PmError> {
    let record = record_path(&pm_home_root(&run.ctx.home));
    if !exists(&record)? {
        return Ok(());
    }
    let closed_at = iso_utc_auto(run.ctx.clock.now());
    if delegate_changes(&read_bytes(&record).map_err(engine)?, &closed_at)?.is_none() {
        return Ok(());
    }
    with_record_lock(&record, || {
        let Some(DelegateChanges { text, filled, closed }) = delegate_changes(&read_bytes(&record).map_err(engine)?, &closed_at)? else { return Ok(()) };
        let backup = run.backup(&record)?;
        replace_record(&record, text.as_bytes()).map_err(engine)?;
        report.changed.push(format!("  [클론] 위임 기록 옛 행 {filled}개에 묶음 칸 채움 (백업: {backup})"));
        for row in closed {
            let copy = text_field(&row, "copy");
            let left = if exists(Path::new(copy))? { "남음" } else { "없음" };
            report.changed.push(format!(
                "  [클론] 끝나지 않은 옛 위임 닫음: {} {} {} — 사본 {copy} ({left})",
                text_field(&row, "ticket"),
                text_field(&row, "role"),
                py_str_value(row.get("ordinal"))
            ));
        }
        Ok(())
    })
}

/// B27 을 적용한 위임 기록 — 새 글, 묶음 칸을 채운 행 수, 닫은 행.
struct DelegateChanges {
    text: String,
    filled: usize,
    closed: Vec<JValue>,
}

/// 위임 기록 바이트에 B27 을 적용한다. 바꿀 행이 없거나 UTF-8 이 아니면 None.
fn delegate_changes(raw: &[u8], closed_at: &str) -> Result<Option<DelegateChanges>, PmError> {
    {
        let Ok(text) = std::str::from_utf8(raw) else { return Ok(None) };
        let mut out = String::with_capacity(text.len());
        let mut filled = 0usize;
        // copy → (마지막 행, 이 실행이 바꾼 행인가)
        let mut last: BTreeMap<String, (JValue, bool)> = BTreeMap::new();
        let mut order: Vec<String> = Vec::new();
        for (index, piece) in py_splitlines(text, true).into_iter().enumerate() {
            let body = line_body(piece);
            let ending = &piece[body.len()..];
            let row = if py_strip(body).is_empty() { None } else { loads(body).ok() };
            let converted = match &row {
                Some(row) => with_cluster(row, index + 1)?,
                None => None,
            };
            let current = match (&converted, row) {
                (Some(converted), _) => {
                    out.push_str(&dumps(&sorted_row(converted), JsonLayout::Compact));
                    out.push_str(ending);
                    filled += 1;
                    Some((converted.clone(), true))
                }
                (None, Some(row)) => {
                    out.push_str(piece);
                    check_row(&row, index + 1)?.is_ok().then_some((row, false))
                }
                (None, None) => {
                    out.push_str(piece);
                    None
                }
            };
            if let Some((row, changed)) = current {
                let copy = text_field(&row, "copy").to_string();
                if !last.contains_key(&copy) {
                    order.push(copy.clone());
                }
                last.insert(copy, (row, changed));
            }
        }
        if filled == 0 {
            return Ok(None);
        }
        let mut closed = Vec::new();
        for copy in &order {
            let (row, changed) = &last[copy];
            if *changed && row.get("collected_at") == Some(&JValue::Null) && row.get("abandoned_at").is_none() {
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str(&dumps(&sorted_row(&closing_row(row, closed_at)), JsonLayout::Compact));
                out.push('\n');
                closed.push(row.clone());
            }
        }
        Ok(Some(DelegateChanges { text: out, filled, closed }))
    }
}

// ── B28~B31 리뷰 라운드 기록 ──

/// 두 자리가 같은 파일 자리인가(링크를 푼 경로). 없는 자리는 부모를 풀어 이름을 붙인다.
fn resolved(path: &Path) -> Result<PathBuf, PmError> {
    match std::fs::canonicalize(path) {
        Ok(real) => Ok(real),
        Err(error) if is_absent(&error) => {
            let parent = path.parent().unwrap_or(path);
            let name = path.file_name().unwrap_or_default();
            match std::fs::canonicalize(parent) {
                Ok(real) => Ok(real.join(name)),
                Err(error) if is_absent(&error) => Ok(path.to_path_buf()),
                Err(error) => Err(engine(FsError::io(error, parent))),
            }
        }
        Err(error) => Err(engine(FsError::io(error, path))),
    }
}

/// 대여 기록 슬롯들의 옛 자리 리뷰 라운드 기록(파일이고 지금 기록과 다른 자리). git 을 부르지 않는다.
fn slot_round_records(run: &Run) -> Result<Vec<PathBuf>, PmError> {
    let home = &run.ctx.home;
    if !exists(&leases_file(home))? {
        return Ok(Vec::new());
    }
    let mut top = read_records_raw(home).map_err(EngineError::from).map_err(engine)?;
    let slots: Vec<String> = object_rows(&mut top, "leases")
        .into_iter()
        .filter_map(|fields| fields.iter().find(|(key, _)| key == "slot").and_then(|(_, value)| value.as_str()).map(str::to_string))
        .collect();
    let current = resolved(&round_record_path(home))?;
    let mut found = Vec::new();
    for slot in slots {
        let folder = slot_path(home, &slot);
        if !is_dir(&folder).map_err(engine)? {
            continue;
        }
        let old = SLOT_ROUND_RECORD_PARTS.iter().fold(folder, |path, part| path.join(part));
        let is_file = std::fs::symlink_metadata(&old).map(|metadata| metadata.is_file());
        match is_file {
            Ok(true) if resolved(&old)? != current && !found.contains(&old) => found.push(old),
            Ok(_) => {}
            Err(error) if is_absent(&error) => {}
            Err(error) => return Err(engine(FsError::io(error, &old))),
        }
    }
    Ok(found)
}

/// 옛 자리 기록 읽기 — UTF-8·JSON·객체가 아니면 그 파일을 적은 엔진 오류.
fn read_old_round_record(path: &Path) -> Result<JValue, PmError> {
    let text = read_text(path).map_err(engine)?;
    loads(&text).map_err(|error| engine(EngineError::new("값 오류", format!("옛 리뷰 라운드 기록을 읽지 못했다: {}: {}", display(path), error.message))))
}

/// B28 — 슬롯의 옛 자리 기록을 지금 기록에 합치고(지금 기록에 없는 리뷰 집계 티켓만), 지금 기록을 쓴 뒤 옛 파일을 백업하고 지운다.
fn old_round_records(run: &Run, report: &mut CloneReport) -> Result<(), PmError> {
    let home = &run.ctx.home;
    let current_path = round_record_path(home);
    for old_path in slot_round_records(run)? {
        round_record_lock(home, || {
            let mut current = read_round_records_raw(&current_path)?;
            let old = read_old_round_record(&old_path)?;
            let (moved, kept) = merge_old_round_records(&mut current, &old)
                .map_err(|problem| engine(EngineError::new("값 오류", format!("옛 리뷰 라운드 기록 형식 오류: {} ({problem})", display(&old_path)))))?;
            let mut backups = Vec::new();
            if !moved.is_empty() {
                if exists(&current_path)? {
                    backups.push(run.backup(&current_path)?);
                }
                write_records(&current_path, &current).map_err(engine)?;
            }
            backups.push(run.backup(&old_path)?);
            std::fs::remove_file(&old_path).map_err(|error| engine(FsError::io(error, &old_path)))?;
            report.changed.push(format!(
                "  [클론] 리뷰 라운드 기록 옮김: {} → {} (옮김 {}, 이미 있어 둠 {}) (백업: {})",
                display(&old_path),
                display(&current_path),
                moved.len(),
                kept.len(),
                backups.join(", ")
            ));
            Ok(())
        })?;
    }
    Ok(())
}

/// 변환 결과 한 줄.
fn round_notes_line(notes: &RoundNotes, backup: &str) -> String {
    let budget = if notes.budget.is_empty() { "없음".to_string() } else { notes.budget.join(", ") };
    format!(
        "  [클론] 리뷰 라운드 기록 고침: acked_through 지움 {}항목, 순번 채움 {}행, count 맞춤 {}항목(채운 행 {}), 예산 절 {budget} (백업: {backup})",
        notes.acked,
        notes.numbered,
        notes.counts.len(),
        notes.filled
    )
}

/// B29~B31 — 지금 자리 기록의 `acked_through`, `number` 만 있는 행, count·예산 절을 바꾼다.
fn round_record_shapes(run: &Run, report: &mut CloneReport) -> Result<(), PmError> {
    let home = &run.ctx.home;
    let path = round_record_path(home);
    if !exists(&path)? {
        return Ok(());
    }
    let mut probe = read_round_records_raw(&path).map_err(engine)?;
    if !convert_round_records(&mut probe, &run.at, &mut uuid4_hex).map_err(engine)?.changed() {
        return Ok(());
    }
    round_record_lock(home, || {
        let mut records = read_round_records_raw(&path)?;
        let notes = convert_round_records(&mut records, &run.at, &mut uuid4_hex)?;
        if !notes.changed() {
            return Ok(());
        }
        let backup = run.backup(&path)?;
        write_records(&path, &records).map_err(engine)?;
        report.changed.push(round_notes_line(&notes, &backup));
        Ok(())
    })
}

// ── B32 Codex 관측 줄 ──

/// 관측 파일 하나에서 Rust 가 읽지 못하는 줄을 뺀 글과 그 줄 번호(1부터). UTF-8 이 아니거나 없으면 None(읽는 쪽처럼 건너뜀).
fn without_unreadable_lines(path: &Path) -> Result<Option<(String, Vec<usize>)>, PmError> {
    if is_dir(path).map_err(engine)? {
        return Ok(None);
    }
    let raw = match read_bytes(path) {
        Ok(raw) => raw,
        Err(FsError::Io { error, .. }) if is_absent(&error) => return Ok(None),
        Err(error) => return Err(engine(error)),
    };
    let Ok(text) = std::str::from_utf8(&raw) else { return Ok(None) };
    let (mut kept, mut dropped) = (String::with_capacity(text.len()), Vec::new());
    for (index, piece) in py_splitlines(text, true).into_iter().enumerate() {
        if rust_unreadable_json_line(line_body(piece)) {
            dropped.push(index + 1);
        } else {
            kept.push_str(piece);
        }
    }
    Ok(Some((kept, dropped)))
}

/// 관측 파일들 가운데 지울 줄이 있는 것.
fn unreadable_observations(target: &Path) -> Result<Vec<(PathBuf, String, Vec<usize>)>, PmError> {
    let mut found = Vec::new();
    for path in audit_paths(target)? {
        if let Some((kept, dropped)) = without_unreadable_lines(&path)? {
            if !dropped.is_empty() {
                found.push((path, kept, dropped));
            }
        }
    }
    Ok(found)
}

/// B32 — Codex 관측 기록에서 Rust 가 읽지 못하는 줄(겹침 초과, 짝 없는 대리 코드)을 백업 뒤 지운다. 깨진 JSON 줄은 두 판 모두 건너뛰므로 둔다.
/// 지울 줄이 없으면 잠금 파일도 만들지 않는다.
fn observation_lines(run: &Run, report: &mut CloneReport) -> Result<(), PmError> {
    let dir = observation_dir(&run.ctx.home);
    if !is_dir(&dir).map_err(engine)? {
        return Ok(());
    }
    let target = dir.join(OBSERVATION_FILE_NAME);
    if unreadable_observations(&target)?.is_empty() {
        return Ok(());
    }
    with_observation_lock(&target, || {
        for (path, kept, dropped) in unreadable_observations(&target)? {
            let backup = run.backup(&path)?;
            replace_observation_file(&path, kept.as_bytes()).map_err(engine)?;
            let numbers: Vec<String> = dropped.iter().map(usize::to_string).collect();
            report.changed.push(format!("  [클론] Codex 관측 기록의 읽지 못하는 줄 지움: {} 줄 {} (백업: {backup})", display(&path), numbers.join(", ")));
        }
        Ok(())
    })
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

/// B33 — 등록 task(할 일 잠금 안)와 보관 task 의 할 일 문서.
fn todo_created(run: &Run, tasks: &[String], report: &mut CloneReport) -> Result<(), PmError> {
    let home = &run.ctx.home;
    for name in tasks {
        let path = task_todo_file(home, name);
        if todo_changes(&path, &run.at)?.is_some() {
            with_task_todo_lock(home, name, || todo_doc(run, name, &path, report))?;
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
    //! 기록 항목 B22~B33 의 단위 시험(설계 TS1: I1~I5, 항목마다 옛 꼴 → 새 꼴, 출력 줄, 백업, 두 번째 실행 0).
    use super::*;
    use crate::clock::{FixedUtcClock, UtcInstant};
    use crate::git::scripted::ScriptedGit;
    use crate::out::{Encoding, Out, Sink};
    use crate::paths::{home_at, task_pm_state_template_file};
    use crate::tempdir::TempDir;
    use pm_core::bridge_rules::BRIDGE_CLOSE_REASON;
    use pm_pycompat::pyjson::loads;

    /// 2026-12-21T05:06:07+00:00.
    const AT: UtcInstant = UtcInstant { secs: 1_797_829_567, micros: 0 };
    const AT_TEXT: &str = "2026-12-21T05:06:07+00:00";
    const BACKUP_ROOT: &str = ".pm_import_backups/2026-12-21";
    const RUN_ID: &str = "0123456789abcdef0123456789abcdef";
    const TEMPLATE: &str = "{{DATE}}\n## 세션 식별 (현재까지 사용된 이름)\n최근 N 차 (sliding window, 기본 3 차):\n";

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
        fn run(&self, v1_clone: bool) -> Result<CloneReport, PmError> {
            let root = self.root();
            let ctx = Ctx { home: home_at(&root, None, None).unwrap(), cwd: &root, env: &self.env, git: &self.git, out: &self.out, clock: &FixedUtcClock(AT) };
            let mut report = CloneReport::default();
            clone_records(&ctx, v1_clone, BACKUP_ROOT, &mut report)?;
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

        fn template(&self) {
            let path = task_pm_state_template_file(&home_at(&self.root(), None, None).unwrap());
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, TEMPLATE).unwrap();
        }

        fn copy(&self, name: &str) -> String {
            display(&self.root().join("copies").join(name))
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

    /// 묶음 칸 없는 v1.10 위임 행(키 정렬, 한 줄).
    fn old_row(ticket: &str, copy: &str, collected: Option<&str>) -> String {
        let collected = collected.map_or("null".to_string(), |at| format!("\"{at}\""));
        format!(
            r#"{{"board_rel":"tickets/rounds/{ticket}/01-architect.md","collected_at":{collected},"copy":{},"ordinal":1,"prepared_at":"2026-01-01T00:00:00+00:00","role":"architect","run_id":"{RUN_ID}","ticket":"{ticket}"}}"#,
            pm_pycompat::pyjson::dumps_str(copy)
        )
    }

    /// v2 새 꼴 기록 전부(대여·task·pm_state·회귀·위임·리뷰·관측·할 일).
    fn new_shape_home(fixture: &Fixture) {
        fixture.template();
        fixture.write(".project_manager/.local/worktree-leases.json", r#"{"leases": [{"slot": "work/app_1", "repo": "app", "session": "", "started": "t", "state": "idle"}], "tasks": [{"name": "main", "prefix": null, "started": "t", "closed_session": 2}]}"#);
        fixture.write(".project_manager/.local/tasks/main/pm_state.md", "2026-12-01\n## 세션 식별 (현재까지 사용된 이름)\n최근 N 차 (sliding window, 기본 3 차):\n  - (아직 완료된 task 세션 없음)\n");
        fixture.write(".project_manager/.local/tasks/main/todo.json", "{\n  \"next_id\": 2,\n  \"todos\": [{\"id\": 1, \"text\": \"t\", \"created\": \"2026-12-01T00:00:00+00:00\"}]\n}\n");
        let row = old_row("T-0001", &fixture.copy("a.md"), Some("2026-01-02T00:00:00+00:00")).replace(r#""collected_at""#, r#""cluster":"C-T-0001","collected_at""#);
        fixture.write(".project_manager/.local/delegate-rounds.jsonl", &format!("{row}\n"));
        fixture.write(".project_manager/.local/review_rounds.json", r#"{"T-0001": {"count": 1, "sequence": 1, "records": [{"id": "a", "number": 1, "sequence": 1}]}, "wave": {"id": "g", "started": null, "spent": 0}}"#);
        fixture.write(".project_manager/.local/delegate-channel/codex-observations.jsonl", "{\"event\": \"x\"}\n{broken\n");
        fixture.write(".project_manager/.local/regression-old-task.json", "{\"scope\": \"x\"}");
    }

    /// I1: 새 꼴 기록만 있는 홈에서는 바뀐 파일(잠금 파일 포함)·백업·출력 0 이다. v1 클론으로 돌려도 같다.
    #[test]
    fn new_shape_records_change_nothing() {
        let fixture = Fixture::new();
        new_shape_home(&fixture);
        let before = fixture.local_tree();
        for v1 in [false, true] {
            let report = fixture.run(v1).unwrap();
            assert_eq!((report.changed.clone(), report.notices.clone()), (Vec::<String>::new(), Vec::<String>::new()));
        }
        assert_eq!(fixture.local_tree(), before);
        assert!(fixture.backups().is_empty());
    }

    /// B22·B23: 옛 칸을 지우고(대여 branch·pid, task open·pid·todos·session), v1 클론에서만 닫힌 task 행에 log 최고 차수를 닫은 차수로 넣는다.
    #[test]
    fn lease_record_old_fields_and_closed_session() {
        let fixture = Fixture::new();
        fixture.template();
        let leases = r#"{"leases": [{"slot": "work/app_1", "repo": "app", "branch": "x", "pid": 1, "state": "idle"}], "tasks": [{"name": "main", "prefix": null, "session": "", "started": "t", "open": false, "pid": 2, "todos": []}, {"name": "live", "prefix": null, "session": "s1", "started": "t"}]}"#;
        fixture.write(".project_manager/.local/worktree-leases.json", leases);
        fixture.write(".project_manager/wiki/log/current.md", "# log\n\n## [2026-12-01] handoff | PM 4차 (task:main) → 다음\n## [2026-12-02] handoff | PM 9차 (task:live) → 다음\n");
        for name in ["main", "live"] {
            fixture.write(&format!(".project_manager/.local/tasks/{name}/pm_state.md"), "2026-12-01\n## 세션 식별 (현재까지 사용된 이름)\n최근 N 차 (sliding window, 기본 3 차):\n  - (아직 완료된 task 세션 없음)\n");
        }
        let report = fixture.run(false).unwrap();
        assert_eq!(report.changed, [format!("  [클론] 대여 기록 옛 칸 지움: 대여 1행, task 2행 (백업: {BACKUP_ROOT}/.project_manager/.local/worktree-leases.json)")]);
        let written = loads(&fixture.read(".project_manager/.local/worktree-leases.json")).unwrap();
        let JValue::Arr(tasks) = written.get("tasks").unwrap() else { panic!() };
        assert!(tasks[0].get("closed_session").is_none() && tasks[0].get("todos").is_none() && tasks[0].get("open").is_none());
        assert!(written.get("leases").and_then(|rows| if let JValue::Arr(rows) = rows { rows[0].get("branch") } else { None }).is_none());
        assert_eq!(std::fs::read_to_string(fixture.path(&format!("{BACKUP_ROOT}/.project_manager/.local/worktree-leases.json"))).unwrap(), leases);
        // v1 클론이 아니면 닫은 차수를 채우지 않는다. v1 클론이면 닫힌 행만(열린 live 는 두고) 채운다.
        assert!(fixture.run(false).unwrap().changed.is_empty());
        assert!(tasks.iter().all(|task| task.get("session").is_none()));
        fixture.write(".project_manager/.local/worktree-leases.json", leases);
        let report = fixture.run(true).unwrap();
        assert_eq!(report.changed.len(), 2, "{:?}", report.changed);
        assert_eq!(report.changed[1], "  [클론] 닫은 차수 채움: main=4");
        let tasks = crate::pool_store::read_tasks(&home_at(&fixture.root(), None, None).unwrap()).unwrap();
        assert_eq!((tasks[0].closed_session, tasks[1].closed_session), (Some(4), None));
        assert!(fixture.run(true).unwrap().changed.is_empty());
    }

    /// B24·B25: 없는 pm_state 는 틀에서 만들고, 핸드오프가 읽지 못하는 pm_state 는 알림만 하고 쓰지 않는다.
    #[test]
    fn pm_state_created_and_unreadable_section_notice() {
        let fixture = Fixture::new();
        fixture.template();
        fixture.write(".project_manager/.local/worktree-leases.json", r#"{"leases": [], "tasks": [{"name": "a", "prefix": null, "started": "t"}, {"name": "b", "prefix": null, "started": "t"}]}"#);
        fixture.write(".project_manager/.local/tasks/b/pm_state.md", "# 세션 식별 절 없음\n");
        let report = fixture.run(false).unwrap();
        let state_a = fixture.path(".project_manager/.local/tasks/a/pm_state.md");
        assert_eq!(report.changed, [format!("  [클론] pm_state 만듦: {}", display(&state_a))]);
        assert!(fixture.read(".project_manager/.local/tasks/a/pm_state.md").starts_with("2026-12-21\n"));
        assert_eq!(report.notices.len(), 1);
        assert!(report.notices[0].starts_with(&format!("  [알림] 핸드오프가 읽지 못하는 pm_state: {} — ", display(&fixture.path(".project_manager/.local/tasks/b/pm_state.md")))), "{:?}", report.notices);
        assert_eq!(fixture.read(".project_manager/.local/tasks/b/pm_state.md"), "# 세션 식별 절 없음\n");
        assert!(fixture.backups().is_empty());
    }

    /// B26: Rust 가 읽는 두 꼴 가운데 깨진 것만 백업 뒤 지운다. 옛 task 이름 기록과 읽을 수 있는 기록은 둔다.
    #[test]
    fn broken_regression_records_removed() {
        let fixture = Fixture::new();
        let workspace = format!("regression-workspace-{}.json", "a".repeat(64));
        fixture.write(".project_manager/.local/regression.json", "{broken");
        fixture.write(&format!(".project_manager/.local/{workspace}"), "[1]");
        fixture.write(".project_manager/.local/regression-old-task.json", "{broken");
        fixture.write(&format!(".project_manager/.local/regression-workspace-{}.json", "A".repeat(64)), "{broken");
        let report = fixture.run(false).unwrap();
        assert_eq!(report.changed.len(), 2, "{:?}", report.changed);
        assert!(report.changed[0].starts_with("  [클론] 깨진 회귀 기록 지움: regression-workspace-"), "{:?}", report.changed);
        assert!(report.changed[1].starts_with("  [클론] 깨진 회귀 기록 지움: regression.json — 회귀 기록 형식 오류: "));
        assert!(report.changed[1].ends_with(&format!("(백업: {BACKUP_ROOT}/.project_manager/.local/regression.json). 회귀를 다시 돌리면 새로 생긴다")));
        assert!(!fixture.path(".project_manager/.local/regression.json").exists() && !fixture.path(&format!(".project_manager/.local/{workspace}")).exists());
        assert!(fixture.path(".project_manager/.local/regression-old-task.json").exists());
        assert_eq!(fixture.backups(), [format!(".project_manager/.local/{workspace}"), ".project_manager/.local/regression.json".to_string()]);
        assert!(fixture.run(false).unwrap().changed.is_empty());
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
        let result = fixture.run(false);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        if readable {
            return; // 권한 검사를 건너뛰는 계정(root)에서는 이 갈래를 만들 수 없다.
        }
        assert!(matches!(result, Err(PmError::Engine(error)) if error.kind == "OS 오류"));
        assert!(path.exists() && fixture.backups().is_empty());
    }

    /// B27: 묶음 칸 없는 행에 `C-<티켓>` 을 채우고(키 정렬 한 줄), 손상 행·빈 줄·묶음 칸 있는 행은 바이트 그대로다. copy 별 마지막 행이 바꾼
    /// 끝나지 않은 행이면 닫는 행을 덧붙인다. 백업은 원본 바이트다.
    #[test]
    fn delegate_rows_get_a_cluster_and_unfinished_old_copies_close() {
        let fixture = Fixture::new();
        let open_copy = fixture.copy("open.md");
        std::fs::create_dir_all(fixture.root().join("copies")).unwrap();
        std::fs::write(&open_copy, "x").unwrap();
        let with_cluster = old_row("T-0003", &fixture.copy("new.md"), None).replace(r#""collected_at""#, r#""cluster":"C-x","collected_at""#);
        let original = format!(
            "{}\r\n\n{{broken\n{}\n{with_cluster}\n{}",
            old_row("T-0001", &fixture.copy("done.md"), Some("2026-01-02T00:00:00+00:00")),
            old_row("T-0002", &open_copy, None),
            old_row("T-0004", &fixture.copy("gone.md"), None)
        );
        fixture.write(".project_manager/.local/delegate-rounds.jsonl", &original);
        let report = fixture.run(false).unwrap();
        assert_eq!(report.changed[0], format!("  [클론] 위임 기록 옛 행 3개에 묶음 칸 채움 (백업: {BACKUP_ROOT}/.project_manager/.local/delegate-rounds.jsonl)"));
        assert_eq!(report.changed[1], format!("  [클론] 끝나지 않은 옛 위임 닫음: T-0002 architect 1 — 사본 {open_copy} (남음)"));
        assert_eq!(report.changed[2], format!("  [클론] 끝나지 않은 옛 위임 닫음: T-0004 architect 1 — 사본 {} (없음)", fixture.copy("gone.md")));
        let written = fixture.read(".project_manager/.local/delegate-rounds.jsonl");
        let lines: Vec<&str> = written.split('\n').collect();
        assert!(lines[0].starts_with(r#"{"board_rel":"tickets/rounds/T-0001/01-architect.md","cluster":"C-T-0001","collected_at":"2026"#) && lines[0].ends_with('\r'));
        assert_eq!((lines[1], lines[2], lines[4]), ("", "{broken", with_cluster.as_str()));
        assert!(lines[3].contains(r#""cluster":"C-T-0002""#) && lines[5].contains(r#""cluster":"C-T-0004""#));
        let closing = loads(lines[6]).unwrap();
        assert_eq!((closing.get("ticket"), closing.get("abandoned_at"), closing.get("discard_reason")), (Some(&JValue::Str("T-0002".into())), Some(&JValue::Str(AT_TEXT.into())), Some(&JValue::Str(BRIDGE_CLOSE_REASON.into()))));
        assert_eq!(loads(lines[7]).unwrap().get("ticket"), Some(&JValue::Str("T-0004".into())));
        assert_eq!(lines.len(), 9);
        assert_eq!(std::fs::read_to_string(fixture.path(&format!("{BACKUP_ROOT}/.project_manager/.local/delegate-rounds.jsonl"))).unwrap(), original);
        // 다리 뒤 기록은 Rust 읽기가 모두 받고(손상 행 하나만 건너뜀) 끝나지 않은 위임은 원래 묶음 칸이 있던 T-0003 하나다.
        let (out, err) = crate::board_git::testhome::captured();
        let rows = crate::delegate_records::ticket_copy_records(&fixture.root(), &out, None, true).unwrap();
        assert_eq!(rows.iter().map(|row| text_field(row, "ticket")).collect::<Vec<_>>(), ["T-0003"]);
        assert_eq!(err.text().lines().count(), 1, "{}", err.text());
        assert!(fixture.run(false).unwrap().changed.is_empty());
    }

    /// I3: 다른 스레드가 위임 기록 잠금을 쥐면 B27 은 기다린다.
    #[test]
    fn delegate_record_waits_for_the_record_lock() {
        let fixture = Fixture::new();
        let original = format!("{}\n", old_row("T-0001", &fixture.copy("done.md"), Some("2026-01-02T00:00:00+00:00")));
        fixture.write(".project_manager/.local/delegate-rounds.jsonl", &original);
        let record = fixture.path(".project_manager/.local/delegate-rounds.jsonl");
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let holder = {
            let record = record.clone();
            std::thread::spawn(move || {
                with_record_lock(&record, || {
                    held_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    Ok(())
                })
                .unwrap();
            })
        };
        held_rx.recv().unwrap();
        let root = fixture.root();
        let runner = std::thread::spawn(move || {
            let sink = || Sink { writer: Box::new(std::io::sink()), terminal: false, encoding: Encoding::Utf8 };
            let (git, env, out) = (ScriptedGit::new(), crate::env::Env::from_pairs(Vec::<(String, String)>::new()), Out::new(sink(), sink()));
            let ctx = Ctx { home: home_at(&root, None, None).unwrap(), cwd: &root, env: &env, git: &git, out: &out, clock: &FixedUtcClock(AT) };
            let mut report = CloneReport::default();
            clone_records(&ctx, false, BACKUP_ROOT, &mut report).map(|()| report.changed.len()).map_err(|error| format!("{error:?}"))
        });
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert_eq!(std::fs::read_to_string(&record).unwrap(), original, "잠금을 쥔 동안 바꾸면 안 된다");
        release_tx.send(()).unwrap();
        holder.join().unwrap();
        assert_eq!(runner.join().unwrap().unwrap(), 1);
        assert!(std::fs::read_to_string(&record).unwrap().contains(r#""cluster":"C-T-0001""#));
    }

    /// B28~B31: 슬롯의 옛 자리 기록은 지금 기록에 없는 티켓만 옮기고 옛 파일을 백업 뒤 지운다. 이어 acked_through·count·예산 절을 고친다.
    #[test]
    fn old_round_records_merge_then_convert() {
        let fixture = Fixture::new();
        fixture.write(".project_manager/.local/worktree-leases.json", r#"{"leases": [{"slot": "work/app_1", "repo": "app", "state": "idle"}, {"slot": "work/gone_1", "repo": "gone"}], "tasks": []}"#);
        fixture.write(".project_manager/.local/review_rounds.json", r#"{"T-0001": {"count": 9, "records": []}}"#);
        let old = r#"{"T-0001": {"count": 1, "records": []}, "T-0002": {"acked_through": 1, "count": 2, "records": [{"id": "a", "number": 1}]}, "wave": {"id": "x"}}"#;
        fixture.write("work/app_1/.project_manager/.local/review_rounds.json", old);
        let report = fixture.run(false).unwrap();
        let current = fixture.path(".project_manager/.local/review_rounds.json");
        let old_path = fixture.path("work/app_1/.project_manager/.local/review_rounds.json");
        assert_eq!(report.changed[0], format!(
            "  [클론] 리뷰 라운드 기록 옮김: {} → {} (옮김 1, 이미 있어 둠 1) (백업: {BACKUP_ROOT}/.project_manager/.local/review_rounds.json, {BACKUP_ROOT}/work/app_1/.project_manager/.local/review_rounds.json)",
            display(&old_path), display(&current)
        ));
        assert!(report.changed[1].starts_with("  [클론] 리뷰 라운드 기록 고침: acked_through 지움 1항목, 순번 채움 1행, count 맞춤 2항목(채운 행 10), 예산 절 없음 (백업: "), "{:?}", report.changed);
        assert!(!old_path.exists());
        assert_eq!(std::fs::read_to_string(fixture.path(&format!("{BACKUP_ROOT}/work/app_1/.project_manager/.local/review_rounds.json"))).unwrap(), old);
        let records = crate::review_rounds::read_records(&current).unwrap();
        assert!(records.get("wave").is_none());
        assert_eq!(records.get("T-0002").unwrap().get("count"), Some(&JValue::Int(2)));
        assert!(fixture.run(false).unwrap().changed.is_empty());
    }

    /// I4: 옛 자리 기록이 JSON 이 아니면 그 파일을 적은 엔진 오류이고 지금 기록과 옛 파일은 그대로다.
    #[test]
    fn unreadable_old_round_record_is_an_engine_error() {
        let fixture = Fixture::new();
        fixture.write(".project_manager/.local/worktree-leases.json", r#"{"leases": [{"slot": "work/app_1", "repo": "app"}], "tasks": []}"#);
        fixture.write(".project_manager/.local/review_rounds.json", r#"{"T-0001": {"count": 0, "records": []}}"#);
        fixture.write("work/app_1/.project_manager/.local/review_rounds.json", "{broken");
        let Err(PmError::Engine(error)) = fixture.run(false) else { panic!("엔진 오류가 아니다") };
        assert!(error.detail.contains(&display(&fixture.path("work/app_1/.project_manager/.local/review_rounds.json"))), "{}", error.detail);
        assert_eq!(fixture.read(".project_manager/.local/review_rounds.json"), r#"{"T-0001": {"count": 0, "records": []}}"#);
        assert!(fixture.path("work/app_1/.project_manager/.local/review_rounds.json").exists());
    }

    /// B32: Rust 가 읽지 못하는 관측 줄만 백업 뒤 지우고 깨진 JSON 줄과 다른 줄은 바이트 그대로다.
    #[test]
    fn unreadable_observation_lines_removed() {
        let fixture = Fixture::new();
        let deep = format!("{}{}", "[".repeat(129), "]".repeat(129));
        let original = format!("{{\"event\": \"a\"}}\r\n{deep}\n{{broken\n{{\"x\": \"\\ud800\"}}\n{{\"event\": \"b\"}}");
        fixture.write(".project_manager/.local/delegate-channel/codex-observations.jsonl", &original);
        let report = fixture.run(false).unwrap();
        let path = fixture.path(".project_manager/.local/delegate-channel/codex-observations.jsonl");
        assert_eq!(report.changed, [format!(
            "  [클론] Codex 관측 기록의 읽지 못하는 줄 지움: {} 줄 2, 4 (백업: {BACKUP_ROOT}/.project_manager/.local/delegate-channel/codex-observations.jsonl)",
            display(&path)
        )]);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"event\": \"a\"}\r\n{broken\n{\"event\": \"b\"}");
        assert!(crate::codex_observation::scan_codex_observation_misses(path.parent().unwrap()).is_ok());
        assert!(fixture.run(false).unwrap().changed.is_empty());
    }

    /// B33: 등록 task 와 보관 task 의 할 일 가운데 등록 시각이 엔진 꼴이 아닌 행을 다리 시각으로 채운다.
    #[test]
    fn todo_created_filled_for_registered_and_archived_tasks() {
        let fixture = Fixture::new();
        fixture.template();
        fixture.write(".project_manager/.local/worktree-leases.json", r#"{"leases": [], "tasks": [{"name": "main", "prefix": null, "started": "t"}]}"#);
        fixture.write(".project_manager/.local/tasks/main/pm_state.md", "2026-12-01\n## 세션 식별 (현재까지 사용된 이름)\n최근 N 차 (sliding window, 기본 3 차):\n  - (아직 완료된 task 세션 없음)\n");
        fixture.write(".project_manager/.local/tasks/main/todo.json", r#"{"next_id": 3, "todos": [{"id": 1, "text": "a", "created": ""}, {"id": 2, "text": "b", "created": "2026-12-01T00:00:00+00:00"}]}"#);
        fixture.write(".project_manager/.local/tasks/_ended/old-20261201/todo.json", r#"{"next_id": 2, "todos": [{"id": 1, "text": "c", "created": "2026-11-30"}]}"#);
        let report = fixture.run(false).unwrap();
        assert_eq!(report.changed, [
            format!("  [클론] 할 일 등록 시각 채움: main #1 ('' → {AT_TEXT})"),
            format!("  [클론] 할 일 등록 시각 채움: old-20261201 #1 ('2026-11-30' → {AT_TEXT})"),
        ]);
        let home = home_at(&fixture.root(), None, None).unwrap();
        let todos = crate::task_store::read_task_todos(&home, "main").unwrap();
        assert_eq!((todos[0].get("created"), todos[1].get("created")), (Some(&JValue::Str(AT_TEXT.into())), Some(&JValue::Str("2026-12-01T00:00:00+00:00".into()))));
        assert_eq!(fixture.backups(), [".project_manager/.local/tasks/_ended/old-20261201/todo.json", ".project_manager/.local/tasks/main/todo.json"]);
        assert!(fixture.run(false).unwrap().changed.is_empty());
    }
}
