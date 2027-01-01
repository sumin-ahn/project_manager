//! `regression run|check`. 전체 시험을 돌리거나 그 기록을 본다.
//!
//! 대상은 `--cwd`, `--task`, 부른 세션이 맡은 일의 슬롯, PM 홈의 차례다. push 훅도 같은 함수(`test_tree`)를 쓴다.

use crate::cli::{RegressionAction, RegressionArgs};
use crate::session_cmd::{interrupt_guard, stop};
use crate::task_args::{execution_actor, resolve_task_workspace_cwd};
use pm_core::exit::{Exit, PmError};
use pm_core::regression_rules::Verdict;
use pm_core::session_rules::{parse_session_name, SessionRole};
use pm_core::shell_render::shlex_quote;
use pm_core::worktree_records::SessionRow;
use pm_infra::ctx::Ctx;
use pm_infra::paths::display;
use pm_infra::regression::{absolute_text, full_tests, judged, slot_check_error, subject, uncommitted, NoSubject, Ran, Shown, Subject};
use pm_infra::session_board::records_of;
use pm_infra::session_commit::with_slot_lock;
use pm_infra::session_store::{caller, sessions_in_env};
use pm_infra::worktree_pool::slot_worktree_at;
use std::path::{Path, PathBuf};

const NOT_A_TARGET: &str = "regression: 검증 대상 아님(PM 홈이 담은 등록 저장소가 없다). 실행·기록하지 않는다.";
const TASK_WITH_CWD: &str = "[중단] --cwd 는 --task, --repo, --slot 과 함께 쓸 수 없다. 대상은 하나로 고른다.";
/// 대여 줄의 상태와 역할.
const LEASED: &str = "leased";
const ROLE_WORK: &str = "work";

/// 전체 시험과 실제 환경 시험의 대상. `named` 가 거짓이면 부르는 쪽이 대상을 적지 않아 PM 홈을 고른 것이다.
pub(crate) struct Target {
    pub tree: PathBuf,
    named: bool,
}

/// 명령에 적은 대상이나 이 세션이 맡은 일의 슬롯, 없으면 PM 홈.
pub(crate) fn target(ctx: &Ctx, command: &str, cwd: Option<&str>, repo: Option<&str>, slot: Option<i64>, task: Option<&str>) -> Result<Target, PmError> {
    let named = |tree| Target { tree, named: true };
    if cwd.is_some() && (repo.is_some() || slot.is_some() || task.is_some()) {
        return Err(PmError::Reject(TASK_WITH_CWD.into()));
    }
    if let Some(identity) = execution_actor(ctx, repo, slot, task)? {
        let task = identity.task.clone().expect("실행 정체성은 task 를 가진다");
        let tree = resolve_task_workspace_cwd(ctx, &identity, &task)?;
        ctx.out.line(&format!("{command}: 작업공간(task {task}) → {}", display(&tree)));
        return Ok(named(tree));
    }
    if let Some(cwd) = cwd {
        if cwd.is_empty() {
            return Err(PmError::Reject(format!("[중단] {command} 의 --cwd 경로가 비어 있다. 검증할 코드 트리 경로를 지정하라.")));
        }
        let tree = absolute_text(ctx.cwd, cwd);
        slot_worktree_at(&tree).map_err(slot_check_error)?;
        return Ok(named(tree));
    }
    let mut slots: Vec<String> = caller(&ctx.home, ctx.env)?.iter().flat_map(|row| row.now_and_waiting().0).filter_map(|work| work.slot.clone()).collect();
    slots.sort_unstable();
    slots.dedup();
    Ok(match slots.as_slice() {
        [slot] => named(pm_infra::paths::slot_path(&ctx.home, slot)),
        _ => Target { tree: ctx.home.root.clone(), named: false },
    })
}

/// `pm board regression run|check`.
pub(crate) fn cmd_regression(ctx: &Ctx, args: &RegressionArgs) -> Result<Exit, PmError> {
    let reason = args.after_failure.as_deref();
    if reason.is_some() && args.action == RegressionAction::Check {
        ctx.out.err_line("사용법: `--after-failure` 는 `pm board regression run` 에만 준다");
        return Ok(Exit::UsageError);
    }
    if let Some(reason) = reason {
        check_reason(ctx, reason)?;
    }
    let target = target(ctx, "regression", args.cwd.as_deref(), args.repo.as_deref(), args.slot, args.task.as_deref())?;
    if !target.named {
        refuse_unnamed(ctx, &target.tree)?;
    }
    if args.action == RegressionAction::Check {
        return check_tree(ctx, &target.tree);
    }
    let guard = interrupt_guard()?;
    let slot = records_of(ctx)?.lease_at(&ctx.home, &target.tree)?.map(|lease| lease.slot.clone());
    let run = || test_tree(ctx, &target.tree, reason, &|| guard.interrupted());
    match slot {
        Some(slot) => Ok(with_slot_lock(ctx, &slot, "전체 시험", &|| guard.interrupted(), run)?.unwrap_or(Exit::Interrupted)),
        None => run(),
    }
}

/// 까닭은 사용자의 터미널과 QA 세션만 적는다.
fn check_reason(ctx: &Ctx, reason: &str) -> Result<(), PmError> {
    let is_qa = |row: SessionRow| parse_session_name(&row.name).is_ok_and(|name| name.role == SessionRole::Qa);
    if !sessions_in_env(ctx.env)?.is_empty() && !caller(&ctx.home, ctx.env)?.is_some_and(is_qa) {
        return Err(stop("까닭은 QA 세션이나 사용자의 터미널에서만 적는다. `pm session assign qa <묶음> '<글>'`"));
    }
    if reason.trim().is_empty() {
        return Err(stop("다시 돌리는 까닭이 비어 있다. 무엇 때문에 실패했는지 적는다"));
    }
    Ok(())
}

/// 대상을 적지 않았고 PM 홈에 등록한 코드가 없는데 빌린 작업 슬롯이 있으면 거절이다. 무엇을 시험하려 했는지 알 수 없다.
fn refuse_unnamed(ctx: &Ctx, tree: &Path) -> Result<(), PmError> {
    if !matches!(subject_of(ctx, tree)?, Err(NoSubject::NotATarget)) {
        return Ok(());
    }
    let records = records_of(ctx)?;
    let slots: Vec<&str> = records.leases.iter().filter(|lease| lease.state == LEASED && lease.role == ROLE_WORK).map(|lease| lease.slot.as_str()).collect();
    if slots.is_empty() {
        return Ok(());
    }
    Err(stop(format!("PM 홈에 등록한 코드가 없다. 시험할 폴더를 적는다: `pm board regression run --cwd <폴더>`. 빌린 슬롯: {}", slots.join(", "))))
}

/// 커밋한 내용(`HEAD`)의 전체 시험.
pub(crate) fn subject_of(ctx: &Ctx, tree: &Path) -> Result<Result<Subject, NoSubject>, PmError> {
    subject(ctx, tree, "HEAD")
}

/// 기록만 본다. 통과했거나 시험이 없는 저장소면 0 이다.
fn check_tree(ctx: &Ctx, tree: &Path) -> Result<Exit, PmError> {
    let subject = match subject_of(ctx, tree)? {
        Ok(subject) => subject,
        Err(problem) => return no_subject(ctx, problem),
    };
    show_kept(ctx, &subject, &judged(ctx, &subject)?)
}

fn no_subject(ctx: &Ctx, problem: NoSubject) -> Result<Exit, PmError> {
    match problem {
        NoSubject::NotATarget => {
            ctx.out.line(NOT_A_TARGET);
            Ok(Exit::Success)
        }
        NoSubject::Refused(reason) => Err(stop(reason)),
    }
}

fn show_kept(ctx: &Ctx, subject: &Subject, verdict: &Verdict) -> Result<Exit, PmError> {
    if matches!(verdict, Verdict::Passed(_) | Verdict::NoTests) {
        ctx.out.line(&subject.verdict_text(verdict));
        return Ok(Exit::Success);
    }
    for line in blocked_lines(subject, verdict) {
        ctx.out.err_line(&line);
    }
    Ok(Exit::Rejected)
}

/// 통과가 아닌 판정과 그때 할 일.
pub(crate) fn blocked_lines(subject: &Subject, verdict: &Verdict) -> Vec<String> {
    let mut lines = vec![subject.verdict_text(verdict)];
    if matches!(verdict, Verdict::Failed(_)) {
        lines.push("같은 내용이라 다시 돌리지 않는다. 고치거나, 코드 밖의 원인이면 QA 가 까닭을 적고 다시 돌린다.".into());
        lines.extend(retry_commands(subject));
    } else {
        lines.push(format!("  pm board regression run --cwd {}", shlex_quote(&display(&subject.folder))));
    }
    lines
}

/// QA 에게 맡기는 명령과 까닭을 적고 다시 돌리는 명령.
pub(crate) fn retry_commands(subject: &Subject) -> [String; 2] {
    let cluster = subject.cluster.as_deref().unwrap_or("<묶음>");
    [
        format!("  pm session assign qa {cluster} '<글>'"),
        format!("  pm board regression run --cwd {} --after-failure '<까닭>'", shlex_quote(&display(&subject.folder))),
    ]
}

/// 폴더의 커밋한 내용의 전체 시험. 통과한 기록이 있으면 돌리지 않고, 실패한 기록은 까닭이 있을 때만 다시 돌린다. push 훅도 이것을 부른다.
pub(crate) fn test_tree(ctx: &Ctx, tree: &Path, after_failure: Option<&str>, stopped: &dyn Fn() -> bool) -> Result<Exit, PmError> {
    let subject = match subject_of(ctx, tree)? {
        Ok(subject) => subject,
        Err(problem) => return no_subject(ctx, problem),
    };
    if after_failure.is_some() {
        let verdict = judged(ctx, &subject)?;
        if !matches!(verdict, Verdict::Failed(_)) {
            return Err(stop(format!("실패한 기록이 없어 까닭을 적을 것이 없다. {}", subject.verdict_text(&verdict))));
        }
    }
    let dirty = uncommitted(ctx, &subject)?;
    match full_tests(ctx, &subject, &dirty, after_failure, Shown::Screen, stopped)? {
        Ran::Kept(verdict) => show_kept(ctx, &subject, &verdict),
        Ran::Judged(verdict @ Verdict::Failed(_)) => {
            ctx.out.err_line(&subject.verdict_text(&verdict));
            ctx.out.err_line("고치거나, 코드 밖의 원인이면 QA 가 까닭을 적고 다시 돌린다.");
            retry_commands(&subject).iter().for_each(|line| ctx.out.err_line(line));
            Ok(Exit::Rejected)
        }
        Ran::Judged(verdict) => {
            ctx.out.line(&subject.verdict_text(&verdict));
            Ok(Exit::Success)
        }
        Ran::Changed(files) => Err(stop(changed_text(&files))),
        Ran::Unrecorded(rc) => {
            ctx.out.err_line(&format!("커밋하지 않은 변경이 있어 결과를 적지 않았다. 시험은 종료 {rc}. 변경: {}", dirty.join(", ")));
            Ok(if rc == 0 { Exit::Success } else { Exit::Rejected })
        }
        Ran::Stopped => Ok(Exit::Interrupted),
    }
}

/// 시험하는 동안 바뀐 것의 글.
pub(crate) fn changed_text(files: &[String]) -> String {
    format!("시험하는 동안 바뀌었다: {}. 결과를 적지 않았다. 바뀌지 않게 한 뒤 같은 명령을 다시 부른다", files.join(", "))
}
