//! 1.x 이전에서 이 PC 에만 있던 파일을 옮기거나 지우는 일: 역할 정의, 리뷰 맥락 문서, 상태 문서, 옛 기록과 원문, 라운드 사본과 표식. v2.1.0 에서 다리와 함께
//! 지운다.
//!
//! 사람이 썼을 수 있는 글은 백업 자리에 옮긴 뒤 지우고 이름을 알린다. 링크는 따라가지 않고 둔다. 없으면 말없이 지나간다. 파일마다 옛 꼴이 있을 때만 하므로
//! 끊긴 뒤 다시 부르면 남은 것부터 한다.

use crate::bridge::CloneReport;
use crate::bridge_board::{same_as_board, same_round, uncollected, V1_COPIES_REL, V1_DELEGATIONS};
use crate::bridge_records::{engine, exists, Run};
use crate::fs::{force_unlink, is_absent, read_bytes, read_text, FsError};
use crate::install_files::metadata_is_linklike;
use crate::paths::{display, tasks_dir, tickets_dir, wiki_dir};
use crate::pool_store::read_records;
use crate::stores::rounds_dir;
use crate::task_lifecycle::add_task_todo;
use crate::task_store::{read_task_todos, ENDED_DIR_NAME};
use pm_core::bridge_round_rules::{is_blank_round, v1_state_decisions};
use pm_core::exit::{EngineError, PmError};
use pm_core::git_policy::GRANT_DIR_NAME;
use pm_core::round_rules::parse_round_filename;
use pm_pycompat::pyjson::{loads, JValue};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// 1.x 가 하네스마다 깔던 역할 정의. git 이 무시하던 파일이고 원본의 기록이 없어 고쳤는지 알 수 없다.
const ROLE_DEFINITION_DIRS: [(&str, &str); 3] = [(".claude/agents", "md"), (".codex/agents", "toml"), (".opencode/agents", "md")];
const ROLE_DEFINITIONS: [&str; 5] = ["architect", "code-reviewer", "developer", "developer-hard", "researcher"];
const REVIEW_CONTEXT_REL: &str = ".project_manager/review_context.local.md";
const STATE_DOCUMENT: &str = "pm_state.md";
const WIKI_STATE_REL: &str = ".project_manager/wiki/pm_state.md";
const DASHBOARD_REL: &str = ".project_manager/wiki/log/dashboard.md";
const LOCAL_REL: &str = ".project_manager/.local";
/// `.local` 바로 아래의 옛 기록. 작업 폴더에도 둘째 것이 있을 수 있다.
const REVIEW_RECORD: &str = "review_rounds.json";
const REVIEW_LOCK: &str = "review_rounds.lock";
const RAW_RECORD: &str = "raw_outputs.json";
/// 위임과 리뷰의 원문을 두던 폴더. 앞의 것은 사람도 파일을 둘 수 있어 엔진이 붙이던 머리말로 가린다.
const RAW_DIR: &str = "delegate";
const RAW_PREFIXES: [&str; 3] = ["pm_delegate_", "additional_reviewer_", "external_review_"];
const REVIEW_RAW_DIR: &str = "review";
/// `.local` 아래의 표식과 잠금 파일.
const MARKS: [&str; 5] = ["delegate-rounds.jsonl.lock", "raw_outputs.json.lock", REVIEW_LOCK, "dashboard.lock", "release-must-fix"];
/// `.local` 아래의 표식 폴더. 엔진이 쓰던 꼴의 이름만 지운다.
const MARK_DIRS: [&str; 2] = ["delegate-channel", "task-session-claims"];
const MARK_SUFFIXES: [&str; 3] = [".json", ".jsonl", ".lock"];
const TODO_LOCK: &str = "todo.lock";
const CTX_DIR: &str = "ctx-stop";
const CTX_PREFIXES: [&str; 2] = ["compact-checkpoint.", "compact-boundary."];
const CTX_SUFFIX: &str = ".done";

// ── 파일을 지우는 함수 ──

/// 한 파일을 어떻게 하나.
pub(crate) enum Fate {
    /// 백업 없이 지운다. 엔진이 만든 사본이나 빈 표식이다.
    Drop,
    /// 백업하고 지운다.
    Backup,
    /// 그대로 둔다.
    Keep,
}

/// 훑은 결과. 경로는 홈에서의 `/` 경로다.
#[derive(Default)]
pub(crate) struct Swept {
    dropped: usize,
    /// (지운 파일, 백업 자리).
    pub backed: Vec<(String, String)>,
    kept: usize,
}

impl Swept {
    pub(crate) fn removed(&self) -> usize {
        self.dropped + self.backed.len()
    }
}

/// `path` 까지 가는 길(홈 뿌리 아래)을 본다. 없는 경로면 None, 있으면 길에 있는 첫 링크(없으면 안쪽 None)다.
fn way(run: &Run, path: &Path) -> Result<Option<Option<PathBuf>>, PmError> {
    let mut here = run.ctx.home.root.clone();
    let inside = path.strip_prefix(&run.ctx.home.root).map_err(|_| engine(EngineError::new("실행 오류", format!("홈 밖의 경로다: {}", display(path)))))?;
    for part in inside.components() {
        here.push(part);
        match std::fs::symlink_metadata(&here) {
            Ok(metadata) if metadata_is_linklike(&metadata) => return Ok(Some(Some(here))),
            Ok(_) => {}
            Err(error) if is_absent(&error) => return Ok(None),
            Err(error) => return Err(engine(FsError::io(error, &here))),
        }
    }
    Ok(Some(None))
}

/// `path`(파일이나 폴더) 아래의 파일마다 `fate` 대로 한다. 빈 폴더가 되면 폴더도 지운다. 링크는 두고 알린다.
pub(crate) fn sweep(run: &Run, path: &Path, fate: &dyn Fn(&Path) -> Result<Fate, PmError>, swept: &mut Swept, report: &mut CloneReport) -> Result<(), PmError> {
    match way(run, path)? {
        None => return Ok(()),
        Some(Some(link)) => {
            let line = format!("  [둠] {} 는 링크라 그대로 두었다. 이제 쓰이지 않는다", run.rel(&link)?);
            if !report.notices.contains(&line) {
                report.notices.push(line);
            }
            return Ok(());
        }
        Some(None) => {}
    }
    if std::fs::symlink_metadata(path).map_err(|error| engine(FsError::io(error, path)))?.is_dir() {
        for name in names_in(path)? {
            sweep(run, &path.join(name), fate, swept, report)?;
        }
        if names_in(path)?.is_empty() {
            std::fs::remove_dir(path).map_err(|error| engine(FsError::io(error, path)))?;
        }
        return Ok(());
    }
    match fate(path)? {
        Fate::Keep => swept.kept += 1,
        Fate::Drop => {
            force_unlink(path, true).map_err(engine)?;
            swept.dropped += 1;
        }
        Fate::Backup => {
            let backup = run.backup(path)?;
            force_unlink(path, true).map_err(engine)?;
            swept.backed.push((run.rel(path)?, backup));
        }
    }
    Ok(())
}

/// 폴더 안의 이름(차례대로). 폴더가 없으면 빈 목록이다.
fn names_in(folder: &Path) -> Result<Vec<String>, PmError> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if is_absent(&error) => return Ok(Vec::new()),
        Err(error) => return Err(engine(FsError::io(error, folder))),
    };
    let mut names = Vec::new();
    for entry in entries {
        names.push(entry.map_err(|error| engine(FsError::io(error, folder)))?.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    Ok(names)
}

fn name_of(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// 한 파일을 백업하고 지운다. 백업 자리를 돌려준다. 없거나 링크면 None 이다.
fn move_away(run: &Run, path: &Path, report: &mut CloneReport) -> Result<Option<String>, PmError> {
    let mut swept = Swept::default();
    sweep(run, path, &|_| Ok(Fate::Backup), &mut swept, report)?;
    Ok(swept.backed.pop().map(|(_, backup)| backup))
}

// ── 사람이 썼을 수 있는 파일 ──

/// 여기서 지우는 파일 가운데 홈의 git 에 커밋돼 있을 수 있는 것(폴더 포함). 1.11 은 모두 무시하게 했지만 사람이 넣어 둔 홈이 있을 수 있다.
pub(crate) fn once_committed() -> Vec<String> {
    role_definitions().chain([REVIEW_CONTEXT_REL, WIKI_STATE_REL, DASHBOARD_REL, LOCAL_REL].map(str::to_string)).collect()
}

/// 1.x 의 역할 정의의 홈 경로.
pub(crate) fn role_definitions() -> impl Iterator<Item = String> {
    ROLE_DEFINITION_DIRS.iter().flat_map(|(folder, suffix)| ROLE_DEFINITIONS.iter().map(move |role| format!("{folder}/{role}.{suffix}")))
}

/// 역할 정의, 리뷰 맥락, 상태 문서. 2.x 의 홈에서도 사람이 같은 이름의 파일을 둘 수 있으므로 1.x 의 표지가 있는 `local.conf` 의 PC 에서만 부른다.
pub(crate) fn move_v1_documents(run: &Run, tasks: &[String], report: &mut CloneReport) -> Result<(), PmError> {
    let root = &run.ctx.home.root;
    let mut roles = Vec::new();
    for (folder, suffix) in ROLE_DEFINITION_DIRS {
        for role in ROLE_DEFINITIONS {
            let rel = format!("{folder}/{role}.{suffix}");
            if let Some(backup) = move_away(run, &root.join(&rel), report)? {
                roles.push(format!("    - {rel} (백업: {backup})"));
            }
        }
    }
    if !roles.is_empty() {
        report.changed.push(format!(
            "  [지움] 역할 정의 {}개. 이제 역할은 `pm session` 이 정한다. 고쳐 쓴 글이 있으면 백업에서 .project_manager/wiki/roles/<역할>.local.md 로 옮겨 적는다",
            roles.len()
        ));
        report.changed.extend(roles);
    }
    if let Some(backup) = move_away(run, &root.join(REVIEW_CONTEXT_REL), report)? {
        report.changed.push(format!(
            "  [지움] {REVIEW_CONTEXT_REL} (백업: {backup}). 옮겨 적을 곳: .project_manager/wiki/roles/code-reviewer.local.md"
        ));
    }
    state_documents(run, tasks, report)
}

/// 상태 문서의 결정을 그 task 의 할 일로 적고 문서를 옮긴다.
fn state_documents(run: &Run, tasks: &[String], report: &mut CloneReport) -> Result<(), PmError> {
    let home = &run.ctx.home;
    let folder = tasks_dir(home);
    // 홈 하나의 문서는 어느 task 의 것인지 적혀 있지 않다. 하나뿐이면 그 task 의 것이다.
    let only = if let [only] = tasks { Some(only.as_str()) } else { None };
    state_document(run, &wiki_dir(home).join(STATE_DOCUMENT), only, true, report)?;
    for task in names_in(&folder)?.into_iter().filter(|name| name != ENDED_DIR_NAME) {
        let registered = tasks.contains(&task).then_some(task.as_str());
        state_document(run, &folder.join(&task).join(STATE_DOCUMENT), registered, true, report)?;
    }
    for ended in names_in(&folder.join(ENDED_DIR_NAME))? {
        state_document(run, &folder.join(ENDED_DIR_NAME).join(ended).join(STATE_DOCUMENT), None, false, report)?;
    }
    Ok(())
}

/// `task` 가 없으면 결정을 옮길 곳이 없다. `show` 면 보이기만 한다.
fn state_document(run: &Run, path: &Path, task: Option<&str>, show: bool, report: &mut CloneReport) -> Result<(), PmError> {
    if way(run, path)? != Some(None) {
        // 없으면 지나가고, 링크면 두고 알린다.
        return move_away(run, path, report).map(|_| ());
    }
    let text = String::from_utf8_lossy(&read_bytes(path).map_err(engine)?).into_owned();
    let decisions = v1_state_decisions(&text);
    let rel = run.rel(path)?;
    let mut said = format!("  [지움] {rel}. 문서는 이제 쓰이지 않는다");
    let mut shown = Vec::new();
    if let Some(task) = task.filter(|_| !decisions.is_empty()) {
        for decision in &decisions {
            let there = read_task_todos(&run.ctx.home, task).map_err(engine)?;
            if !there.iter().any(|todo| todo.get("text").and_then(JValue::as_str) == Some(decision.as_str())) {
                add_task_todo(run.ctx, task, decision).map_err(crate::bootstrap_collect::slot_op_error)?;
                report.todos += 1;
            }
        }
        said = format!("  [옮김] {rel} 의 결정 {}건을 task {task} 의 할 일로 적었다. 문서는 이제 쓰이지 않는다", decisions.len());
    } else if show && !decisions.is_empty() {
        said = format!("{said}. 남은 결정 {}건은 `pm config task todo add <task> '<글>'` 로 적는다", decisions.len());
        shown = decisions.iter().map(|decision| format!("    - {decision}")).collect();
    }
    let backup = move_away(run, path, report)?.unwrap_or_default();
    report.changed.push(format!("{said} (백업: {backup})"));
    report.changed.extend(shown);
    Ok(())
}

// ── 엔진의 옛 기록 ──

/// 옛 위임과 리뷰의 기록, 라운드 사본, 표식. 2.x 가 쓰지 않는 이름이라 옛 파일이 있을 때마다 한다.
pub(crate) fn clear_v1_records(run: &Run, report: &mut CloneReport) -> Result<(), PmError> {
    let home = &run.ctx.home;
    let local = &home.local_dir;
    let folders = work_folders(run)?;
    let mut kept_copies: Vec<PathBuf> = Vec::new();
    for item in uncollected(home)? {
        // 받은 뒤 고치지 않은 사본은 board 의 라운드와 같아 잃을 글이 없다.
        if same_as_board(home, &item)? {
            continue;
        }
        report.notices.push(format!(
            "  [알림] 돌려받지 않은 위임의 글이 이 PC 에 있다: {} {}, {}. 2.x 에는 돌려받는 명령이 없다. `pm session assign` 으로 이을 때 이 글을 쓰고, 다 쓴 뒤 그 폴더를 지운다",
            item.ticket,
            item.role,
            display(&item.copy)
        ));
        kept_copies.extend(item.copy.parent().map(Path::to_path_buf));
    }

    // 백업하고 지우는 기록.
    let mut records = vec![local.join(RAW_RECORD)];
    // 남은 사본이 있는 동안에는 그것을 가리키는 기록도 둔다. 지우면 다음 `pm update` 가 사본을 알아보지 못한다.
    records.extend(kept_copies.is_empty().then(|| local.join(V1_DELEGATIONS)));
    records.extend(folders.iter().map(|folder| in_local(folder, REVIEW_RECORD)));
    for path in records {
        if let Some(backup) = move_away(run, &path, report)? {
            report.changed.push(format!("  [지움] {} (백업: {backup})", run.rel(&path)?));
        }
    }
    let mut raw = Swept::default();
    let engine_raw = |path: &Path| Ok(if RAW_PREFIXES.iter().any(|prefix| name_of(path).starts_with(prefix)) { Fate::Backup } else { Fate::Keep });
    sweep(run, &local.join(RAW_DIR), &engine_raw, &mut raw, report)?;
    let kept = raw.kept;
    sweep(run, &local.join(REVIEW_RAW_DIR), &|_| Ok(Fate::Backup), &mut raw, report)?;
    if raw.removed() > 0 {
        report.changed.push(format!("  [지움] 옛 위임과 리뷰의 원문 {}개 (백업: {}/.project_manager/.local/)", raw.removed(), run.backup_root));
        if kept > 0 {
            report.changed.push(format!("  [둠] .project_manager/.local/{RAW_DIR}/ 의 엔진이 만들지 않은 파일 {kept}개"));
        }
    }

    // 백업 없이 지우는 사본과 표식.
    let mut marks = Swept::default();
    let copy_fate = |path: &Path| copy_fate(run, path, &kept_copies);
    for folder in &folders {
        sweep(run, &folder.join(V1_COPIES_REL), &copy_fate, &mut marks, report)?;
        sweep(run, &in_local(folder, REVIEW_LOCK), &|_| Ok(Fate::Drop), &mut marks, report)?;
    }
    for name in MARKS {
        sweep(run, &local.join(name), &|_| Ok(Fate::Drop), &mut marks, report)?;
    }
    for name in MARK_DIRS {
        let fate = |path: &Path| Ok(if MARK_SUFFIXES.iter().any(|suffix| name_of(path).ends_with(suffix)) { Fate::Drop } else { Fate::Backup });
        sweep(run, &local.join(name), &fate, &mut marks, report)?;
    }
    sweep(run, &wiki_dir(home).join("log").join("dashboard.md"), &|_| Ok(Fate::Drop), &mut marks, report)?;
    for folder in [tasks_dir(home), tasks_dir(home).join(ENDED_DIR_NAME)] {
        for name in names_in(&folder)? {
            sweep(run, &folder.join(name).join(TODO_LOCK), &|_| Ok(Fate::Drop), &mut marks, report)?;
        }
    }
    let old_ctx = |name: &str| CTX_PREFIXES.iter().any(|prefix| name.starts_with(prefix)) || name.ends_with(CTX_SUFFIX);
    for name in names_in(&local.join(CTX_DIR))?.into_iter().filter(|name| old_ctx(name)) {
        sweep(run, &local.join(CTX_DIR).join(name), &|_| Ok(Fate::Drop), &mut marks, report)?;
    }
    for name in names_in(&local.join(GRANT_DIR_NAME))? {
        let path = local.join(GRANT_DIR_NAME).join(name);
        if is_v1_grant(&path)? {
            sweep(run, &path, &|_| Ok(Fate::Drop), &mut marks, report)?;
        }
    }
    if marks.dropped > 0 {
        report.changed.push(format!("  [지움] 1.x 가 남긴 사본과 표식 {}개", marks.dropped));
    }
    if !marks.backed.is_empty() {
        report.changed.push(format!("  [지움] 1.x 의 사본과 표식 폴더에 있던, 내용이 다른 파일 {}개", marks.backed.len()));
        report.changed.extend(marks.backed.iter().map(|(rel, backup)| format!("    - {rel} (백업: {backup})")));
    }
    Ok(())
}

fn in_local(folder: &Path, name: &str) -> PathBuf {
    folder.join(".project_manager").join(".local").join(name)
}

/// 라운드 사본을 두었을 수 있는 폴더: 홈과 대여 기록의 작업 폴더. 홈 밖은 손대지 않는다.
fn work_folders(run: &Run) -> Result<BTreeSet<PathBuf>, PmError> {
    let home = &run.ctx.home;
    let leases = read_records(home).map_err(EngineError::from)?.leases;
    let mut folders: BTreeSet<PathBuf> = leases.iter().map(|lease| crate::paths::slot_path(home, &lease.slot)).filter(|path| path.starts_with(&home.root)).collect();
    folders.insert(home.root.clone());
    Ok(folders)
}

/// 라운드 사본 폴더의 파일. 입력으로 넣어 준 것(`spec.md`, `rounds/`)과 board 의 라운드와 같은 글, 비어 있는 양식은 지우고, 다른 글은 백업한다.
fn copy_fate(run: &Run, path: &Path, kept: &[PathBuf]) -> Result<Fate, PmError> {
    if kept.iter().any(|folder| path.starts_with(folder)) {
        return Ok(Fate::Keep);
    }
    let folder = path.parent().unwrap_or(path);
    let name = name_of(path);
    if name == "spec.md" || name_of(folder) == "rounds" {
        return Ok(Fate::Drop);
    }
    let Some((_, role)) = parse_round_filename(&name) else { return Ok(Fate::Backup) };
    if same_round(path, &rounds_dir(&tickets_dir(&run.ctx.home)).join(name_of(folder)).join(&name))? {
        return Ok(Fate::Drop);
    }
    let blank = match read_text(path) {
        Ok(text) => is_blank_round(&role, &text).unwrap_or(false),
        Err(FsError::Decode(_)) => false,
        Err(error) => return Err(engine(error)),
    };
    Ok(if blank { Fate::Drop } else { Fate::Backup })
}

/// 1.x 가 적은 1회 허락 기록인가. 누가 적었는지의 칸이 없어 2.x 가 쓰지 못한다. 폴더는 두 판이 함께 쓴다.
fn is_v1_grant(path: &Path) -> Result<bool, PmError> {
    let stem = name_of(path).strip_suffix(".json").map(str::to_string);
    let named = stem.is_some_and(|stem| stem.len() == 64 && stem.bytes().all(|byte| byte.is_ascii_hexdigit()));
    if !named || !exists(path)? {
        return Ok(false);
    }
    let text = match read_text(path) {
        Ok(text) => text,
        Err(FsError::Decode(_)) => return Ok(false),
        Err(FsError::Io { error, .. }) if is_absent(&error) => return Ok(false),
        Err(error) => return Err(engine(error)),
    };
    Ok(matches!(loads(&text), Ok(JValue::Obj(ref fields)) if fields.iter().any(|(key, _)| key == "argv") && !fields.iter().any(|(key, _)| key == "harness")))
}
