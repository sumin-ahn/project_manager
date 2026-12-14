//! `live-test record|check` (Python `cli/regression_cmd._live_test_record`·`cmd_live_test`, `app/completion_check._live_test_check`).
//!
//! record 는 실행 홈 local.conf `qa.live.cmd` 를 대상 트리에서 띄워 rc 로 판정하고 보호 훅이 읽는 기록 자리(`live-test.json`)에
//! 쓴다. 띄우기 전에 진행 중 표시(`rc: pending` fail)를 쓰고, 남은 must-fix 와 플랫폼 칸 증거를 확인한다. check 는 기록이 `--rev`
//! 의 green 인지 읽기만 한다(남은 must-fix 표시만 고친다). 기록 손상은 엔진 오류다(D5). 빈 `--cwd` 는 거절이고(D6), 없는 `--cwd` 는
//! 진행 중 표시를 쓰기 전에 엔진 오류다(D10). core 기록은 기록 자리의 `regression.json` 하나다(D9). `--cwd` 와 활성 슬롯은 git 을
//! 부르기 전에 슬롯 `.git` 을 확인한다.

use crate::board_regression::slot_checked;
use crate::cli::{LiveTestAction, LiveTestArgs};
use crate::task_args::{execution_actor, resolve_task_workspace_cwd};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::identity_args::NO_WORK_FOLDER_FIX;
use pm_core::regression_rules::{live_test_rev_matches, short, top_level_problem, MIN_SHORT_REV};
use pm_infra::clock::now_utc;
use pm_infra::completion_check::{sync_release_must_fix_marker, MarkerSyncError};
use pm_infra::ctx::Ctx;
use pm_infra::fs::{is_absent, is_dir, read_text, write_json_atomic, FsError};
use pm_infra::git::git_head_at;
use pm_infra::lease_store::session_name;
use pm_infra::paths::display;
use pm_infra::regression::{absolute_text, active_slot_path, run_platform_cells};
use pm_infra::regression_store::{resolve_live_test_flag, resolve_regression_flag, LiveTestMode};
use pm_infra::release::{
    ensure_record_folder, live_test_command, must_fix_block_guidance, refuse_release_for_must_fix, release_core_context,
    release_core_problem, release_evidence_problem, release_rounds_records, LIVE_TEST_COMMAND_UNSET,
};
use pm_infra::verification::run;
use pm_pycompat::pyjson::{loads, py_str_value, JValue};
use std::path::{Path, PathBuf};

/// Rust 판에만 있는 라이브 시험 기록 형식 오류의 이름.
const LIVE_TEST_RECORD_ERROR: &str = "라이브 시험 기록";
const BROKEN_SIDECAR: &str = "live-test: fail — 보호훅 engine-root sidecar 무효 (hooksPath 설치됐으나 PM 홈 board.py 미해소) — 기록 위치와 훅 read 위치가 갈릴 수 있어 거부(false-green 차단). engine-root sidecar 수리 또는 `pm-config repo add` 재실행. 릴리즈 차단.";
const CWD_WITH_IDENTITY: &str = "[중단] live-test record의 --cwd는 --task/--repo/--slot과 함께 쓸 수 없다. 외부 경로 override를 허용하지 않는다. 경로 핀은 --cwd <경로>만, task 작업공간은 --cwd 없이 --task <task> [--repo <repo> --slot <N>]로 실행하라.";
const RECORD_EMPTY_CWD: &str = "[중단] live-test record의 --cwd 경로가 비어 있다. 검증할 코드 트리 경로를 지정하라.";
const CHECK_EMPTY_CWD: &str = "[중단] live-test check 의 --cwd 경로가 비어 있다. 검증할 코드 트리 경로를 지정하라.";

/// `cmd_live_test`.
pub(crate) fn cmd_live_test(ctx: &Ctx, args: &LiveTestArgs) -> Result<Exit, PmError> {
    match args.action {
        LiveTestAction::Record => record(ctx, args),
        LiveTestAction::Check => check(ctx, args),
    }
}

fn text(value: &str) -> JValue {
    JValue::Str(value.to_string())
}

fn write(flag: &Path, fields: Vec<(&str, JValue)>) -> Result<(), PmError> {
    let record = JValue::Obj(fields.into_iter().map(|(key, value)| (key.to_string(), value)).collect());
    write_json_atomic(flag, &record).map_err(|error| PmError::Engine(error.into()))
}

/// 남은 must-fix 표시 동기 — 잠금·표시 쓰기 실패는 안내와 rc 1(`Ok(Err)`), 판정 오류는 엔진 오류(D7).
fn sync_marker(ctx: &Ctx, flag: &Path) -> Result<Result<Vec<String>, Exit>, PmError> {
    match sync_release_must_fix_marker(ctx, flag) {
        Ok(problems) => Ok(Ok(problems)),
        Err(MarkerSyncError::Judgment(error)) => Err(error.into()),
        Err(MarkerSyncError::Marker(error)) => {
            ctx.out.err_line(&format!(
                "live-test: fail — 남은 must-fix 표시를 원자 갱신할 수 없어 차단 ({}: {}). 기록 파일/`.local` 권한을 복구한 뒤 다시 실행하세요.",
                error.kind, error.detail
            ));
            Ok(Err(Exit::Rejected))
        }
    }
}

/// `_live_test_cwd` 와 앞 판정 — 실행할 폴더(절대 경로). `--cwd` 는 `--task`/`--repo`/`--slot` 과 섞지 못하고 비울 수 없다.
fn record_cwd(ctx: &Ctx, args: &LiveTestArgs) -> Result<PathBuf, PmError> {
    if let Some(cwd) = args.cwd.as_deref() {
        if args.task.is_some() || args.repo.is_some() || args.slot.is_some() {
            return Err(PmError::Reject(CWD_WITH_IDENTITY.into()));
        }
        if cwd.is_empty() {
            return Err(PmError::Reject(RECORD_EMPTY_CWD.into()));
        }
        let cwd = absolute_text(ctx.cwd, cwd);
        slot_checked(&cwd)?;
        return Ok(cwd);
    }
    if let Some(task) = args.task.as_deref().filter(|task| !task.is_empty()) {
        let identity = execution_actor(ctx, args.repo.as_deref(), args.slot, Some(task))?.expect("task 가 있으면 실행 정체성이 있다");
        let tree = resolve_task_workspace_cwd(ctx, &identity, task)?;
        ctx.out.line(&format!("live-test: 작업공간(task {task}) → {}", display(&tree)));
        return Ok(tree);
    }
    let actor = execution_actor(ctx, args.repo.as_deref(), args.slot, args.task.as_deref())?;
    let session = session_name(&ctx.home, ctx.env, actor.as_ref().and_then(|identity| identity.task.as_deref()))?;
    let Some(slot) = active_slot_path(ctx, session.as_deref())? else {
        return Err(PmError::Reject(format!(
            "[중단] live-test cwd 미해소 — 이 세션의 활성 슬롯을 특정할 수 없다(활성 슬롯이 여럿이거나 이 홈이 아직 슬롯 행으로 등록되지 않았다). PM 홈으로 말없이 대체하면 tests 없는 트리에서 broken slot 을 수집해 false fail 이 되므로 거부한다. `--task <task>`(폴더가 2개 이상이면 `--repo <repo> --slot <N>` 추가)로 실행하거나 `--cwd <worktree 절대경로>` 로 직접 지정하라. {NO_WORK_FOLDER_FIX}"
        )));
    };
    slot_checked(&slot)?;
    Ok(slot)
}

fn set(record: &mut Vec<(&str, JValue)>, key: &'static str, value: JValue) {
    match record.iter_mut().find(|(name, _)| *name == key) {
        Some(slot) => slot.1 = value,
        None => record.push((key, value)),
    }
}

fn as_fields(record: &[(&str, JValue)]) -> Vec<(String, JValue)> {
    record.iter().map(|(key, value)| (key.to_string(), value.clone())).collect()
}

/// `_live_test_record`.
fn record(ctx: &Ctx, args: &LiveTestArgs) -> Result<Exit, PmError> {
    let cwd = record_cwd(ctx, args)?;
    let (flag, mode) = resolve_live_test_flag(&ctx.home, ctx.git, &cwd)?;
    if mode == LiveTestMode::Broken {
        ctx.out.err_line(BROKEN_SIDECAR);
        return Ok(Exit::Rejected);
    }
    let Some(command) = live_test_command(&ctx.home).map_err(EngineError::from)? else {
        ctx.out.err_line(LIVE_TEST_COMMAND_UNSET);
        return Ok(Exit::Rejected);
    };
    let cwd_text = display(&cwd);
    ensure_record_folder(&flag).map_err(EngineError::from)?;
    write(&flag, vec![("head", text("")), ("status", text("fail")), ("rc", text("pending")), ("ts", text(&now_utc(ctx.clock)))])?;
    let problems = match sync_marker(ctx, &flag)? {
        Ok(problems) => problems,
        Err(exit) => return Ok(exit),
    };
    if !problems.is_empty() {
        return refuse_release_for_must_fix(ctx, &flag, &cwd, &problems);
    }
    let context = release_core_context(ctx, &flag, &cwd_text)?;
    let commands = context.commands.clone();
    let start_head = if commands.is_empty() { String::new() } else { git_head_at(ctx.git, &cwd).map_err(EngineError::from)? };
    let mut problem = context.problem.clone();
    let mut snapshot: Vec<(&str, JValue)> = Vec::new();
    let mut cells: Vec<JValue> = Vec::new();
    let mut provisional: Option<Vec<(&str, JValue)>> = None;
    if problem.is_none() && !commands.is_empty() {
        match context.core.as_ref().filter(|_| !start_head.is_empty()) {
            None => problem = Some("core evidence missing".into()),
            Some(core) => {
                problem = release_core_problem(ctx, core, &context.target_repo, &start_head)?;
                let (core_flag, core_mode) = resolve_regression_flag(&ctx.home, ctx.git, Path::new(&context.target_repo))?;
                if core_mode == LiveTestMode::Broken || core_flag.parent() != flag.parent() {
                    problem = Some("core evidence coordinates mismatch".into());
                }
            }
        }
        if problem.is_none() && !is_dir(&cwd).map_err(EngineError::from)? {
            problem = Some("release cwd missing".into());
        }
        if problem.is_none() {
            let core = context.core.as_ref().expect("문제가 없으면 core 기록이 있다");
            for key in ["command", "conf_anchor"] {
                snapshot.push((key, core.iter().find(|(name, _)| name == key).map(|(_, value)| value.clone()).unwrap_or(JValue::Null)));
            }
            let platforms = run_platform_cells(ctx, &commands, &cwd, &start_head)?;
            cells = platforms.cells.clone();
            let mut draft = vec![
                ("head", text(&start_head)),
                ("status", text("pass")),
                ("rc", JValue::Int(0)),
                ("ts", text(&now_utc(ctx.clock))),
                ("cwd", text(&cwd_text)),
                ("platforms", JValue::Arr(cells.clone())),
            ];
            draft.extend(snapshot.iter().cloned());
            if !platforms.passed {
                set(&mut draft, "status", text("fail"));
                set(&mut draft, "rc", platforms.rc.clone());
                write(&flag, draft.clone())?;
                problem = Some(format!("platform red: {}", py_str_value(Some(&platforms.rc))));
            } else {
                problem = release_evidence_problem(ctx, &as_fields(&draft), &flag, &start_head)?;
            }
            provisional = Some(draft);
        }
    }
    if let Some(problem) = problem {
        match provisional {
            None => write(&flag, vec![("head", text(&start_head)), ("status", text("fail")), ("rc", text(&problem)), ("ts", text(&now_utc(ctx.clock)))])?,
            Some(mut draft) if draft.iter().any(|(key, value)| *key == "status" && *value == text("pass")) => {
                set(&mut draft, "status", text("fail"));
                set(&mut draft, "rc", text("evidence-drift"));
                write(&flag, draft)?;
            }
            Some(_) => {}
        }
        ctx.out.err_line(&format!("live-test: fail — {problem}. 릴리즈 차단."));
        return Ok(Exit::Rejected);
    }
    ctx.out.line(&format!("live-test: $ {command}  (cwd={cwd_text})"));
    let rc = run(ctx, &cwd, &command)?;
    let head = git_head_at(ctx.git, &cwd).map_err(EngineError::from)?;
    let mut passed = rc == 0 && (commands.is_empty() || (!start_head.is_empty() && head == start_head));
    ensure_record_folder(&flag).map_err(EngineError::from)?;
    let mut record = vec![
        ("head", text(&head)),
        ("status", text(if passed { "pass" } else { "fail" })),
        ("rc", JValue::Int(i128::from(rc))),
        ("ts", text(&now_utc(ctx.clock))),
    ];
    if !commands.is_empty() {
        record.extend(snapshot.iter().cloned());
        set(&mut record, "head", text(&start_head));
        set(&mut record, "cwd", text(&cwd_text));
        set(&mut record, "platforms", JValue::Arr(cells));
        if passed {
            if release_evidence_problem(ctx, &as_fields(&record), &flag, &start_head)?.is_some() {
                set(&mut record, "status", text("fail"));
                set(&mut record, "rc", text("evidence-drift"));
                passed = false;
            }
        } else if head != start_head {
            set(&mut record, "rc", text("head-drift"));
        }
    }
    write(&flag, record)?;
    let head_shown = if head.is_empty() { "?".to_string() } else { short(&head) };
    if passed {
        ctx.out.line(&format!("live-test: pass @ {head_shown} (rc=0) ✓"));
        return Ok(Exit::Success);
    }
    let reason = if !commands.is_empty() && head != start_head {
        format!("HEAD drift ({} → {head_shown})", short(&start_head))
    } else {
        format!("release red (rc={rc})")
    };
    ctx.out.err_line(&format!("live-test: fail @ {head_shown} — {reason}. 릴리즈 차단."));
    Ok(Exit::Rejected)
}

/// 라이브 시험 기록 — 없으면 None, JSON 아님·객체 아님은 엔진 오류(D5).
fn read_live_record(flag: &Path) -> Result<Option<Vec<(String, JValue)>>, EngineError> {
    let content = match read_text(flag) {
        Ok(content) => content,
        Err(FsError::Io { error, .. }) if is_absent(&error) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let shown = display(flag);
    let failure = |detail: String| EngineError::new(LIVE_TEST_RECORD_ERROR, format!("라이브 시험 기록 형식 오류: {shown}: {detail}"));
    match loads(&content).map_err(|error| failure(error.message))? {
        JValue::Obj(fields) => Ok(Some(fields)),
        other => Err(failure(top_level_problem(&other))),
    }
}

/// `_live_test_check` — 기록이 `--rev` 의 green 인가(보호 훅이 부른다). 읽기만 하고 남은 must-fix 표시만 고친다.
fn check(ctx: &Ctx, args: &LiveTestArgs) -> Result<Exit, PmError> {
    let Some(rev) = args.rev.as_deref().filter(|rev| !rev.is_empty()) else {
        ctx.out.err_line("live-test check: --rev <sha> 필요 (push 대상 커밋).");
        return Ok(Exit::Rejected);
    };
    let cwd = match args.cwd.as_deref() {
        Some("") => return Err(PmError::Reject(CHECK_EMPTY_CWD.into())),
        Some(cwd) => {
            let cwd = absolute_text(ctx.cwd, cwd);
            slot_checked(&cwd)?;
            cwd
        }
        None => ctx.home.root.clone(),
    };
    let (flag, mode) = resolve_live_test_flag(&ctx.home, ctx.git, &cwd)?;
    if mode == LiveTestMode::Broken {
        ctx.out.err_line(BROKEN_SIDECAR);
        return Ok(Exit::Rejected);
    }
    let problems = match sync_marker(ctx, &flag)? {
        Ok(problems) => problems,
        Err(exit) => return Ok(exit),
    };
    if !problems.is_empty() {
        ctx.out.err_line(&must_fix_block_guidance(&problems, &release_rounds_records(&flag)));
        return Ok(Exit::Rejected);
    }
    let Some(data) = read_live_record(&flag)? else {
        ctx.out.err_line("live-test: 기록 없음 — `board.py live-test record` 필요 (릴리즈 차단).");
        return Ok(Exit::Rejected);
    };
    let get = |key: &str| data.iter().find(|(name, _)| name == key).map(|(_, value)| value);
    if get("status") != Some(&text("pass")) {
        ctx.out.err_line(&format!(
            "live-test: RED (status={}, rc={}) — 릴리즈 차단.",
            py_str_value(get("status")),
            py_str_value(get("rc"))
        ));
        return Ok(Exit::Rejected);
    }
    let head = get("head");
    if !live_test_rev_matches(rev, head) {
        ctx.out.err_line(&format!(
            "live-test: rev 불일치 (기록 {} ≠ --rev {rev}). --rev 는 커밋 ID 전체나 앞 {MIN_SHORT_REV}자 이상이어야 한다. 다른 커밋이면 `live-test record` 재실행 필요 (릴리즈 차단).",
            py_str_value(head)
        ));
        return Ok(Exit::Rejected);
    }
    let head = py_str_value(head);
    if get("platforms").is_some() {
        if let Some(problem) = release_evidence_problem(ctx, &data, &flag, &head)? {
            ctx.out.err_line(&format!("live-test: platform snapshot 불일치({problem}) — 릴리즈 차단."));
            return Ok(Exit::Rejected);
        }
    } else {
        let context = release_core_context(ctx, &flag, &display(&cwd))?;
        if !context.commands.is_empty() || context.problem.is_some() {
            let shown = context.problem.unwrap_or_else(|| "현재 선언 플랫폼 존재".to_string());
            ctx.out.err_line(&format!("live-test: platform snapshot 누락({shown}) — live-test record 재실행 필요. 릴리즈 차단."));
            return Ok(Exit::Rejected);
        }
    }
    ctx.out.line(&format!("live-test: green @ {head} ✓"));
    Ok(Exit::Success)
}
