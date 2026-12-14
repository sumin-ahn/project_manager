//! `regression run|check` (Python `cli/regression_cmd.py` 의 회귀 몫).
//!
//! 대상 트리는 `--task` 의 슬롯, `--cwd` 의 폴더, 둘 다 없으면 PM 홈이다. 둘 다 없고 대여 중인 work 슬롯이 둘 이상이면 슬롯마다
//! 자기 적용 값으로 순회한다. run 은 검증 명령을 대상 트리에서 띄워 rc 0 만 pass 로 기록하고(실행 앞뒤 HEAD 가 다르면 fail), check
//! 는 같은 트리·HEAD·명령의 green 기록만 통과시킨다. 빈 `--cwd` 는 거절한다(D6). `--cwd` 와 순회 슬롯은 git 을 부르기 전에 슬롯
//! `.git` 을 확인한다(`slot_worktree_at`, `.git` 없는 대여 슬롯은 엔진 오류).

use crate::cli::{RegressionAction, RegressionArgs};
use crate::task_args::{execution_actor, resolve_task_workspace_cwd};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::handoff_text::source_label;
use pm_core::identity_args::Workspace;
use pm_core::regression_rules::{core_record_green, core_record_stale, short, slot_state_label};
use pm_infra::ctx::Ctx;
use pm_infra::git::git_head_at;
use pm_infra::paths::{display, slot_path};
use pm_infra::regression::{
    absolute_text, applied_command, core_record, leased_regression_workspaces, read_core_record, regression_slot_state,
    slot_check_error, tree_verification, SlotState, TreeVerificationError,
};
use pm_infra::regression_store::{regression_flag_for, resolve_regression_flag, write_regression_flag, LiveTestMode};
use pm_infra::verification::{resolve, run};
use pm_infra::worktree_pool::{slot_worktree_at, SlotOpError, SlotRefusal};
use pm_pycompat::pyjson::{py_str_value, JValue};
use std::path::{Path, PathBuf};

const NOT_A_TARGET: &str = "regression: 검증 대상 아님(PM 홈이 담은 등록 저장소가 없다). 실행·기록하지 않는다.";
const BROKEN_SIDECAR: &str = "regression: 보호 훅 engine-root 기록 자리가 무효다. 실행·기록하지 않는다.";
const TASK_WITH_CWD: &str =
    "[중단] --task 모드에서는 --cwd를 명시할 수 없다, 외부 경로 override를 허용하지 않는다. 기존 repo/slot 좌표로 선택하라.";
const EMPTY_CWD: &str = "[중단] regression 의 --cwd 경로가 비어 있다. 검증할 코드 트리 경로를 지정하라.";

/// `_unset_text(repo, slot)` — 정하는 명령 둘(저장소 대상), 대상이 슬롯이면 슬롯 대상 하나를 덧붙인다.
fn unset_text(repo: &str, slot: Option<&str>) -> String {
    let text = format!(
        "regression: 검증 방법을 정하지 않았다({}). 정하는 명령: `pm-config verify {repo} none`(검증 없음) 또는 `pm-config verify {repo} \"command: <명령>\"`.",
        slot.unwrap_or(repo)
    );
    match slot {
        Some(slot) => format!("{text} 이 슬롯만 정하려면 `pm-config verify {slot} <값>`."),
        None => text,
    }
}

/// 슬롯 확인 실패를 명령 오류로.
pub(crate) fn slot_checked(path: &Path) -> Result<(), PmError> {
    slot_worktree_at(path).map_err(|error| PmError::Engine(slot_check_error(error)))
}

/// `_single_tree` — `--task` 의 슬롯(안내 줄을 쓴다), `--cwd` 의 폴더. 둘 다 없으면 None(순회 또는 PM 홈).
fn single_tree(ctx: &Ctx, args: &RegressionArgs) -> Result<Option<PathBuf>, PmError> {
    if let Some(task) = args.task.as_deref().filter(|task| !task.is_empty()) {
        if args.cwd.is_some() {
            return Err(PmError::Reject(TASK_WITH_CWD.into()));
        }
        let identity = execution_actor(ctx, args.repo.as_deref(), args.slot, Some(task))?.expect("task 가 있으면 실행 정체성이 있다");
        let tree = resolve_task_workspace_cwd(ctx, &identity, task)?;
        ctx.out.line(&format!("regression: 작업공간(task {task}) → {}", display(&tree)));
        return Ok(Some(tree));
    }
    execution_actor(ctx, args.repo.as_deref(), args.slot, args.task.as_deref())?;
    let Some(cwd) = args.cwd.as_deref() else { return Ok(None) };
    if cwd.is_empty() {
        return Err(PmError::Reject(EMPTY_CWD.into()));
    }
    let tree = absolute_text(ctx.cwd, cwd);
    slot_checked(&tree)?;
    Ok(Some(tree))
}

/// `[중단] <글>` 과 rc 1.
fn stop(ctx: &Ctx, text: impl std::fmt::Display) -> Exit {
    ctx.out.err_line(&format!("[중단] {text}"));
    Exit::Rejected
}

/// `cmd_regression`.
pub(crate) fn cmd_regression(ctx: &Ctx, args: &RegressionArgs) -> Result<Exit, PmError> {
    let tree = match single_tree(ctx, args)? {
        Some(tree) => tree,
        None => {
            let workspaces = match leased_regression_workspaces(&ctx.home)? {
                Ok(workspaces) => workspaces,
                Err(error) => return Err(PmError::Reject(format!("[중단] {error}"))),
            };
            if workspaces.len() >= 2 {
                return match args.action {
                    RegressionAction::Run => multi_run(ctx, &workspaces),
                    RegressionAction::Check => multi_check(ctx, &workspaces),
                };
            }
            ctx.home.root.clone()
        }
    };
    let judged = match tree_verification(ctx, &tree) {
        Ok(judged) => judged,
        Err(TreeVerificationError::Target(error)) => return Ok(stop(ctx, error)),
        Err(TreeVerificationError::Notation(error)) => return Ok(stop(ctx, error)),
        Err(TreeVerificationError::Pm(error)) => return Err(error),
    };
    let Some((repo, slot)) = judged.target else {
        ctx.out.line(NOT_A_TARGET);
        return Ok(Exit::Success);
    };
    let resolved = judged.resolved.expect("대상이면 적용 값을 해소했다");
    if resolved.value.is_none() {
        ctx.out.err_line(&unset_text(&repo, slot.as_deref()));
        return Ok(Exit::Rejected);
    }
    let Some(command) = applied_command(Some(&resolved)).map(str::to_string) else {
        let source = source_label(resolved.source.expect("값이 있으면 출처가 있다"));
        ctx.out.line(&format!("regression: 검증 없음(출처: {source}). 실행·기록하지 않는다."));
        return Ok(Exit::Success);
    };
    if args.action == RegressionAction::Check {
        return check_tree(ctx, &tree, &command);
    }
    let (flag, mode) = resolve_regression_flag(&ctx.home, ctx.git, &tree)?;
    if mode == LiveTestMode::Broken {
        ctx.out.err_line(BROKEN_SIDECAR);
        return Ok(Exit::Rejected);
    }
    run_and_record(ctx, &tree, &command, &flag, "regression", None)
}

/// `_run_and_record` — 대상 트리에서 명령을 띄우고 rc 로 green·red 를 기록한다. 실행 중 HEAD 가 바뀌면 rc 와 상관없이 `head-drift`
/// red 다. 시작 HEAD 를 읽지 못하면 `head-drift` fail 기록과 rc 1.
fn run_and_record(ctx: &Ctx, tree: &Path, command: &str, flag: &Path, label: &str, session: Option<&str>) -> Result<Exit, PmError> {
    let tree_text = display(tree);
    let expected = git_head_at(ctx.git, tree).map_err(EngineError::from)?;
    if expected.is_empty() {
        let record = core_record("", "fail", JValue::Str("head-drift".into()), &tree_text, command, session, ctx.clock);
        write_regression_flag(flag, &record).map_err(EngineError::from)?;
        ctx.out.err_line(&format!("{label}: 시작 HEAD 해소 실패({tree_text})"));
        return Ok(Exit::Rejected);
    }
    ctx.out.line(&format!("{label}: $ {command}  (cwd={tree_text})"));
    let rc = run(ctx, tree, command)?;
    let (mut status, mut recorded) = (if rc == 0 { "pass" } else { "fail" }, JValue::Int(i128::from(rc)));
    if git_head_at(ctx.git, tree).map_err(EngineError::from)? != expected {
        (status, recorded) = ("fail", JValue::Str("head-drift".into()));
    }
    let record = core_record(&expected, status, recorded.clone(), &tree_text, command, session, ctx.clock);
    write_regression_flag(flag, &record).map_err(EngineError::from)?;
    ctx.out.line(&format!("{label}: {status} (rc={}) @ {}", py_str_value(Some(&recorded)), short(&expected)));
    Ok(if status == "pass" { Exit::Success } else { Exit::Rejected })
}

/// `_check_tree` — 같은 트리·HEAD·명령의 green 기록이면 rc 0, 아니면 rc 1. 명령은 띄우지 않는다.
fn check_tree(ctx: &Ctx, tree: &Path, command: &str) -> Result<Exit, PmError> {
    let (flag, mode) = resolve_regression_flag(&ctx.home, ctx.git, tree)?;
    if mode == LiveTestMode::Broken {
        ctx.out.err_line(BROKEN_SIDECAR);
        return Ok(Exit::Rejected);
    }
    let Some(data) = read_core_record(&flag, false)? else {
        ctx.out.err_line("regression: 기록 없음. `board.py regression run` 필요.");
        return Ok(Exit::Rejected);
    };
    let tree_text = display(tree);
    let head = git_head_at(ctx.git, tree).map_err(EngineError::from)?;
    if head.is_empty() {
        ctx.out.err_line(&format!("regression: stale({tree_text} 의 HEAD 해소 실패). 재실행 필요."));
        return Ok(Exit::Rejected);
    }
    if let Some(stale) = core_record_stale(&data, &tree_text, &head, command, None) {
        ctx.out.err_line(&format!("regression: stale({stale}). 재실행 필요."));
        return Ok(Exit::Rejected);
    }
    if !core_record_green(&data) {
        let rc = data.iter().find(|(key, _)| key == "rc").map(|(_, value)| value);
        ctx.out.err_line(&format!("regression: RED @ {} (rc={}). push 차단.", short(&head), py_str_value(rc)));
        return Ok(Exit::Rejected);
    }
    ctx.out.line(&format!("regression: green @ {}", short(&head)));
    Ok(Exit::Success)
}

/// 순회 작업공간 하나의 계획 — 작업공간과 명령(None 이면 검증 없음).
type Planned<'a> = Vec<(&'a Workspace, Option<String>)>;

fn workspace_label(workspace: &Workspace) -> String {
    format!("{}@{}", workspace.session.as_deref().unwrap_or(""), workspace.slot)
}

/// `_workspace_commands` — 슬롯마다 적용 값을 실행 전에 해소한다. 정하지 않은 슬롯은 안내 줄로 모은다. 표기 오류는 거절 글
/// (`Err(Err(글))`), 그 밖은 엔진 오류다.
fn workspace_commands<'a>(ctx: &Ctx, workspaces: &'a [Workspace]) -> Result<Result<(Vec<String>, Planned<'a>), String>, PmError> {
    let mut unset = Vec::new();
    let mut planned = Vec::new();
    for workspace in workspaces {
        let repo = workspace.repo.as_deref().unwrap_or("");
        let resolved = match resolve(ctx, repo, Some(&workspace.slot)) {
            Ok(resolved) => resolved,
            Err(SlotOpError::Refused(SlotRefusal::VerifyNotation(error))) => return Ok(Err(format!("[중단] {error}"))),
            Err(SlotOpError::Refused(refusal)) => return Err(EngineError::new(refusal.type_name(), refusal.to_string()).into()),
            Err(SlotOpError::Pm(error)) => return Err(error),
        };
        if resolved.value.is_none() {
            unset.push(unset_text(repo, Some(&workspace.slot)));
            continue;
        }
        planned.push((workspace, applied_command(Some(&resolved)).map(str::to_string)));
    }
    Ok(Ok((unset, planned)))
}

fn no_verify_text(labels: &[String]) -> String {
    if labels.is_empty() {
        String::new()
    } else {
        format!(" · 검증 없음 [{}]", labels.join(", "))
    }
}

/// 순회 계획을 세우고 정하지 않은 슬롯이 있으면 안내 줄을 쓴다(그때 None).
fn plan<'a>(ctx: &Ctx, workspaces: &'a [Workspace]) -> Result<Result<Planned<'a>, Exit>, PmError> {
    match workspace_commands(ctx, workspaces)? {
        Err(line) => {
            ctx.out.err_line(&line);
            Ok(Err(Exit::Rejected))
        }
        Ok((unset, _)) if !unset.is_empty() => {
            for line in unset {
                ctx.out.err_line(&line);
            }
            Ok(Err(Exit::Rejected))
        }
        Ok((_, planned)) => Ok(Ok(planned)),
    }
}

/// `_regression_multi_check` — 명령 실행 슬롯이 모두 green 이면 rc 0. 정하지 않은 슬롯이 있으면 rc 1. 실행하지 않는다.
fn multi_check(ctx: &Ctx, workspaces: &[Workspace]) -> Result<Exit, PmError> {
    let planned = match plan(ctx, workspaces)? {
        Ok(planned) => planned,
        Err(exit) => return Ok(exit),
    };
    let mut not_green = Vec::new();
    let mut no_verify = Vec::new();
    let mut green = Vec::new();
    for (workspace, command) in &planned {
        let label = workspace_label(workspace);
        let Some(command) = command else {
            no_verify.push(label);
            continue;
        };
        let (state, rc) = regression_slot_state(ctx, workspace, command)?;
        if state == SlotState::Green {
            green.push(label);
        } else {
            not_green.push(slot_state_label(&label, state.as_str(), rc.as_ref()));
        }
    }
    let count = workspaces.len();
    if !not_green.is_empty() {
        ctx.out.err_line(&format!(
            "regression(M={count}): 미검증 슬롯 [{}]{}. `regression run` 필요.",
            not_green.join(", "),
            no_verify_text(&no_verify)
        ));
        return Ok(Exit::Rejected);
    }
    ctx.out.line(&format!("regression(M={count}): green [{}]{}", green.join(", "), no_verify_text(&no_verify)));
    Ok(Exit::Success)
}

/// `_regression_multi_run` — 정하지 않은 슬롯이 있으면 아무것도 실행·기록하지 않고 rc 1. 검증 없음 슬롯은 건너뛰고, 명령 슬롯은
/// 작업공간 기록이 green 이면 건너뛰고 아니면 실행한다.
fn multi_run(ctx: &Ctx, workspaces: &[Workspace]) -> Result<Exit, PmError> {
    let planned = match plan(ctx, workspaces)? {
        Ok(planned) => planned,
        Err(exit) => return Ok(exit),
    };
    let (mut skipped, mut ran, mut red, mut no_verify) = (0usize, 0usize, Vec::new(), Vec::new());
    for (workspace, command) in &planned {
        let label = workspace_label(workspace);
        let Some(command) = command else {
            no_verify.push(label);
            continue;
        };
        if regression_slot_state(ctx, workspace, command)?.0 == SlotState::Green {
            skipped += 1;
            continue;
        }
        ran += 1;
        let tree = slot_path(&ctx.home, &workspace.slot);
        let (base, mode) = resolve_regression_flag(&ctx.home, ctx.git, &tree)?;
        if mode == LiveTestMode::Broken {
            ctx.out.err_line(&format!("regression[{label}]: 보호 훅 engine-root 기록 자리가 무효다. 실행·기록하지 않는다."));
            red.push(label);
            continue;
        }
        let session = workspace.session.as_deref();
        let flag = regression_flag_for(&ctx.home, session, base.parent(), Some(&workspace.slot));
        if run_and_record(ctx, &tree, command, &flag, &format!("regression[{label}]"), session)? != Exit::Success {
            red.push(label);
        }
    }
    let summary = format!("regression(M={}): skip {skipped} · run {ran}{}", workspaces.len(), no_verify_text(&no_verify));
    if !red.is_empty() {
        ctx.out.err_line(&format!("{summary} · RED [{}]", red.join(", ")));
        return Ok(Exit::Rejected);
    }
    ctx.out.line(&format!("{summary} · green"));
    Ok(Exit::Success)
}
