//! `pm hook git pre-push|pre-commit|home-pre-push` — git 이 부르는 짧은 훅 파일의 판정 (Python `infra/protected_hooks.py` 의 두 셸
//! 본문과 `infra/pre_push_hook.py` 의 PM 홈 훅 본문).
//!
//! 짧은 훅 파일(사용자 결정 U4 B 가정)이 `exec '<pm>' --home '<홈>' hook git …` 로 부른다. 보호 목록과 검사 방식은 push·commit 때
//! 홈 설정에서 읽는다(U6 의 K7 가정, sidecar 없음). 판정에 필요한 것을 얻지 못하면 거절 또는 엔진 오류다. 실패가 통과 쪽 값으로
//! 바뀌는 자리는 우회 기록의 `dirty=unknown` 하나다(R7-06 설계 14장 P3). 엔진 일(회귀, 라이브 시험 확인, lint)은 저장소 지시 변수를
//! 뺀 환경(깨끗한 Env)으로 부른다. 막는 조건은 쓰기 앞이다.
//!
//! Ctrl+C: 이 명령은 Ctrl+C 처리기를 걸지 않는다(깃발이 없다). Ctrl+C 는 기본 신호 처리로 프로세스를 끝내고 git 은 0 아닌 종료를
//! 거부로 본다. 판 확인(U3)은 `pm` 진입(R6-07)과 `hook` 묶음(R7-07) 몫이라 여기서 보지 않는다.

use crate::board_lint::cmd_lint;
use crate::board_live_test::cmd_live_test;
use crate::board_regression::cmd_regression;
use crate::cli::{value, LintArgs, LiveTestAction, LiveTestArgs, PmCommand, RegressionAction, RegressionArgs};
use clap::{ArgMatches, Command};
use pm_core::areas_rules::{validate_protected_tokens, validate_repo_name, DEFAULT_PROTECTED, SYMREF_BRANCH_PREFIX};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::git_hook_rules::{
    bypass_audit_line, bypass_reason, bypass_used, parse_must_fix_marker, parse_push_refs, pushed_branch, refuse_branchless_commit,
    refuse_bypass_log_not_regular, refuse_bypass_log_write, refuse_bypass_without_reason, refuse_clean_unknown, refuse_dirty_tree,
    refuse_head_pin, refuse_live_test_not_green, refuse_marker_blocked, refuse_marker_malformed, refuse_marker_unreadable,
    refuse_protected_commit, refuse_protected_push, refuse_self_test_failed, self_test_start, zulu_time, CheckMode, Dirty, MustFixMarker,
    ALLOW_PROTECTED_COMMIT, ALLOW_PROTECTED_PUSH, SELF_TEST_BYPASS_REASON, SKIP_LIVE_TEST, SKIP_SELF_TEST, SWITCH_ON,
};
use pm_infra::areas_store::repo_protected_cell;
use pm_infra::clock::iso_seconds;
use pm_infra::ctx::Ctx;
use pm_infra::env::Env;
use pm_infra::fs::{append_atomic, is_absent, read_bytes, FsError};
use pm_infra::git::{CachingGit, RealGit};
use pm_infra::git_hooks::{hook_env, protected_hook_dir};
use pm_infra::paths::display;
use pm_infra::record_push::is_own_push;
use pm_infra::release::RELEASE_MUST_FIX_MARKER_NAME;
use pm_infra::repo_protection::protected_push_check_mode;
use pm_pycompat::pyfmt::{py_repr_str, py_strip};
use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};

const NAME: &str = "hook";
const GIT: &str = "git";
const PRE_PUSH: &str = "pre-push";
const PRE_COMMIT: &str = "pre-commit";
const HOME_PRE_PUSH: &str = "home-pre-push";
/// 우회 기록 파일 이름(훅 폴더 안).
const BYPASS_LOG_NAME: &str = "self-test-bypass.log";
/// `git symbolic-ref` 의 "브랜치 없는 HEAD".
const SYMBOLIC_REF_DETACHED: i32 = 1;

/// `pm hook …` 의 갈래 — git 훅(R7-06)과 하네스 훅(R7-07, `hook.rs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookCommand {
    Git(HookGitCommand),
    Harness(crate::hook::HarnessHook),
}

/// `pm hook git …` 의 하위 명령 셋(R7-06 설계 14장 P6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookGitCommand {
    PrePush { repo: String },
    PreCommit { repo: String },
    HomePrePush,
}

/// 하위 명령 정의.
pub fn hook_command() -> Command {
    let repo = || value("repo").long("repo").value_name("저장소").required(true).help("보호 훅이 걸린 등록 저장소 이름.");
    let git = Command::new(GIT)
        .about("git 이 부르는 짧은 훅 파일의 판정.")
        .disable_help_subcommand(true)
        .subcommand_required(true)
        .subcommand(Command::new(PRE_PUSH).about("보호 브랜치 pre-push 판정(표준 입력의 ref 줄).").arg(repo()))
        .subcommand(Command::new(PRE_COMMIT).about("보호 브랜치 pre-commit 판정.").arg(repo()))
        .subcommand(Command::new(HOME_PRE_PUSH).about("PM 홈 pre-push 판정(회귀와 lint)."));
    Command::new(NAME).about("훅 진입.").disable_help_subcommand(true).subcommand_required(true).subcommand(git).subcommands(crate::hook::harness_subcommands())
}

/// 해석 결과를 명령으로.
pub fn parse_hook(matches: &ArgMatches) -> PmCommand {
    let (group, git) = matches.subcommand().expect("hook 의 하위 명령은 필수");
    if group != GIT {
        return PmCommand::Hook(HookCommand::Harness(crate::hook::parse_harness(group, git)));
    }
    let (name, m) = git.subcommand().expect("hook git 의 하위 명령은 필수");
    let repo = || m.get_one::<String>("repo").cloned().expect("필수 인자");
    PmCommand::Hook(HookCommand::Git(match name {
        PRE_PUSH => HookGitCommand::PrePush { repo: repo() },
        PRE_COMMIT => HookGitCommand::PreCommit { repo: repo() },
        HOME_PRE_PUSH => HookGitCommand::HomePrePush,
        other => unreachable!("정의하지 않은 hook git 하위 명령: {other}"),
    }))
}

/// git 이 표준 입력으로 주는 ref 줄.
fn pushed_refs() -> Result<Vec<u8>, PmError> {
    let mut input = Vec::new();
    std::io::stdin().read_to_end(&mut input).map_err(|error| EngineError::from(FsError::Io { error, path: None, path2: None }))?;
    Ok(input)
}

/// `pm hook …` 진입. 두 pre-push 는 표준 입력을 끝까지 읽는다(검증 명령은 빈 입력을 받는다).
pub(crate) fn cmd_hook(ctx: &Ctx, command: &HookCommand) -> Result<Exit, PmError> {
    let command = match command {
        HookCommand::Git(command) => command,
        HookCommand::Harness(_) => unreachable!("하네스 훅은 홈을 찾기 전에 갈라진다(`hook::run_harness`)"),
    };
    match command {
        HookGitCommand::PrePush { repo } => run_pre_push(ctx, repo, &pushed_refs()?),
        HookGitCommand::PreCommit { repo } => run_pre_commit(ctx, repo),
        HookGitCommand::HomePrePush => run_home_pre_push(ctx, &pushed_refs()?),
    }
}

/// 값이 정확히 `1` 인가(셸 `[ "$X" = "1" ]`, UTF-8 이 아닌 값은 꺼짐).
fn switched_on(env: &Env, name: &str) -> bool {
    env.get_os(name) == Some(OsStr::new(SWITCH_ON))
}

fn refuse(ctx: &Ctx, lines: &[String]) -> Exit {
    for line in lines {
        ctx.out.err_line(line);
    }
    Exit::Rejected
}

/// `--repo` 값 — 저장소 이름 규칙(R3-05)을 어기면 엔진 오류다(훅 폴더·bare 경로를 만든다).
fn checked_repo(repo: &str) -> Result<&str, PmError> {
    if validate_repo_name(repo) {
        return Ok(repo);
    }
    Err(EngineError::new("값 오류", format!("hook git --repo 값이 저장소 이름 규칙을 어긴다: {}", py_repr_str(repo))).into())
}

/// 깨끗한 Env 로 새 git 실행기를 세운 맥락에서 `body` 를 돌린다(물려받은 환경으로 기억한 git 답을 같이 쓰지 않는다).
fn with_clean_ctx<T>(ctx: &Ctx, body: impl FnOnce(&Ctx) -> Result<T, PmError>) -> Result<T, PmError> {
    let env = hook_env(ctx)?;
    let real = RealGit::new(&env)?;
    let git = CachingGit::new(&real);
    let clean = Ctx { home: ctx.home.clone(), cwd: ctx.cwd, env: &env, git: &git, out: ctx.out, clock: ctx.clock };
    body(&clean)
}

/// 엔진 일의 결과 — 성공이면 true, 다른 종료·거절 글(그 글을 낸 뒤)이면 false, 엔진 오류는 그대로 올린다.
fn engine_step(ctx: &Ctx, result: Result<Exit, PmError>) -> Result<(bool, Exit), PmError> {
    match result {
        Ok(Exit::Success) => Ok((true, Exit::Success)),
        Ok(exit) => Ok((false, exit)),
        Err(PmError::Reject(text)) => {
            ctx.out.err_line(&text);
            Ok((false, Exit::Rejected))
        }
        Err(error) => Err(error),
    }
}

/// `regression check --cwd <뿌리>`, 성공이 아니면 `regression run --cwd <뿌리>`. 마지막 종료.
fn check_or_run(ctx: &Ctx, root: &Path) -> Result<(bool, Exit), PmError> {
    let args = |action| RegressionArgs { action, cwd: Some(display(root)), repo: None, slot: None, task: None };
    let checked = engine_step(ctx, cmd_regression(ctx, &args(RegressionAction::Check)))?;
    if checked.0 {
        return Ok(checked);
    }
    engine_step(ctx, cmd_regression(ctx, &args(RegressionAction::Run)))
}

/// 판정에 쓰는 보호 목록 — `areas.md` 의 `protected` 칸 원문을 읽어 행 없음·빈 칸이면 기본 목록, 값이 있으면 목록 규칙을 지킨
/// 이름들이다. 규칙을 어긴 칸은 기본 목록으로도 쓰지 않고 칸 값과 사유를 실은 엔진 오류다(목록이 꺼져 보호 push·commit 이 통과하지
/// 않게, F-002).
fn protected_list(ctx: &Ctx, repo: &str) -> Result<Vec<String>, PmError> {
    let Some(cell) = repo_protected_cell(&ctx.home, repo)?.filter(|cell| !py_strip(cell).is_empty()) else {
        return Ok(DEFAULT_PROTECTED.iter().map(|name| name.to_string()).collect());
    };
    validate_protected_tokens(&cell).map_err(|reason| {
        EngineError::new(
            "값 오류",
            format!("areas.md 의 {repo} 행 protected 칸 {} 이 보호 목록 규칙을 어겨 보호 브랜치를 정할 수 없다 — {reason}", py_repr_str(&cell)),
        )
        .into()
    })
}

/// 보호 ref 하나(브랜치, push 하는 sha).
struct ProtectedRef {
    branch: String,
    sha: String,
}

/// G1 판정 — 설계 5.2절의 차례.
pub(crate) fn run_pre_push(ctx: &Ctx, repo: &str, input: &[u8]) -> Result<Exit, PmError> {
    let repo = checked_repo(repo)?;
    let refs = parse_push_refs(input).map_err(|line| {
        EngineError::new(
            "값 오류",
            format!(
                "pre-push 표준 입력 줄이 `<local ref> <local sha> <remote ref> <remote sha>` 꼴이 아니다: {}",
                py_repr_str(&String::from_utf8_lossy(&line))
            ),
        )
    })?;
    let mut protected: Option<Vec<String>> = None;
    let mut targets = Vec::new();
    for push in &refs {
        let Some(branch) = pushed_branch(push.remote_ref) else { continue };
        if protected.is_none() {
            protected = Some(protected_list(ctx, repo)?);
        }
        let listed = protected.as_ref().expect("방금 읽었다");
        if listed.iter().any(|name| name.as_bytes() == branch) {
            targets.push(ProtectedRef {
                branch: String::from_utf8_lossy(branch).into_owned(),
                sha: String::from_utf8_lossy(push.local_sha).into_owned(),
            });
        }
    }
    let Some(first) = targets.first() else { return Ok(Exit::Success) };
    if !switched_on(ctx.env, ALLOW_PROTECTED_PUSH) {
        return Ok(refuse(ctx, &refuse_protected_push(&first.branch)));
    }
    let decision = protected_push_check_mode(ctx, repo)?;
    if let Some(warning) = &decision.warning {
        ctx.out.err_line(warning);
    }
    match decision.mode {
        CheckMode::Release => with_clean_ctx(ctx, |clean| release(clean, &targets)),
        CheckMode::SelfTest if switched_on(ctx.env, SKIP_SELF_TEST) => with_clean_ctx(ctx, |clean| bypass(clean, repo, &targets)),
        CheckMode::SelfTest => self_test(ctx, repo, &targets),
    }
}

/// release — 라이브 시험 우회면 표식이 clear 일 때만 다음 ref, 아니면 그 sha 의 `live-test check`.
fn release(ctx: &Ctx, targets: &[ProtectedRef]) -> Result<Exit, PmError> {
    let skip = switched_on(ctx.env, SKIP_LIVE_TEST);
    for target in targets {
        if skip {
            let marker = match read_bytes(&ctx.home.local_dir.join(RELEASE_MUST_FIX_MARKER_NAME)) {
                Ok(bytes) => Some(bytes),
                Err(FsError::Io { error, .. }) if is_absent(&error) => None,
                Err(error) => return Err(EngineError::from(error).into()),
            };
            match parse_must_fix_marker(marker.as_deref()) {
                MustFixMarker::Clear => continue,
                MustFixMarker::Unreadable => return Ok(refuse(ctx, &refuse_marker_unreadable(&target.branch))),
                MustFixMarker::Blocked => return Ok(refuse(ctx, &refuse_marker_blocked(&target.branch))),
                MustFixMarker::Malformed(first) => return Ok(refuse(ctx, &refuse_marker_malformed(&target.branch, &first))),
            }
        }
        let args = LiveTestArgs { action: LiveTestAction::Check, rev: Some(target.sha.clone()), cwd: None, repo: None, slot: None, task: None };
        if !engine_step(ctx, cmd_live_test(ctx, &args))?.0 {
            return Ok(refuse(ctx, &refuse_live_test_not_green(&target.branch)));
        }
    }
    Ok(Exit::Success)
}

/// self-test 우회 — 사유·기록 자리를 덧붙이기 앞에서 확인하고, 보호 ref 마다 감사 줄을 덧붙인다(HEAD 고정·clean·검증은 하지 않는다).
fn bypass(ctx: &Ctx, repo: &str, targets: &[ProtectedRef]) -> Result<Exit, PmError> {
    let raw = ctx.env.get(SELF_TEST_BYPASS_REASON)?.unwrap_or_default();
    let Some(reason) = bypass_reason(raw) else { return Ok(refuse(ctx, &refuse_bypass_without_reason())) };
    let log = protected_hook_dir(&ctx.home, repo).join(BYPASS_LOG_NAME);
    match std::fs::symlink_metadata(&log) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => {
            return Ok(refuse(ctx, &refuse_bypass_log_not_regular()));
        }
        Ok(_) => {}
        Err(error) if is_absent(&error) => {}
        Err(error) => return Err(EngineError::from(FsError::Io { error, path: Some(display(&log)), path2: None }).into()),
    }
    let shown = display(&log);
    for target in targets {
        let dirty = match ctx.git.run_fresh(ctx.cwd, &["status", "--porcelain", "--untracked-files=normal"], &[], None) {
            Ok(output) if output.code == 0 && output.stdout.is_empty() => Dirty::False,
            Ok(output) if output.code == 0 => Dirty::True,
            // 감사 값이다 — 띄우기 실패·0 아닌 종료는 unknown 으로 적고 우회를 계속한다(14장 P3).
            Ok(_) | Err(_) => Dirty::Unknown,
        };
        let at = zulu_time(&iso_seconds(ctx.clock.now(), 0));
        let line = bypass_audit_line(&at, repo, &target.branch, &target.sha, dirty, &reason);
        if append_atomic(&log, &line).is_err() {
            return Ok(refuse(ctx, &refuse_bypass_log_write()));
        }
        for text in bypass_used(&target.branch, &target.sha, dirty, &reason, &shown) {
            ctx.out.err_line(&text);
        }
    }
    Ok(Exit::Success)
}

/// self-test — 모든 보호 ref 의 HEAD 고정을 먼저 보고(물려받은 환경), clean 확인과 검증은 깨끗한 Env 로 한 번 한다.
fn self_test(ctx: &Ctx, repo: &str, targets: &[ProtectedRef]) -> Result<Exit, PmError> {
    let toplevel = ctx.git.run_fresh(ctx.cwd, &["rev-parse", "--show-toplevel"], &[], None).map_err(EngineError::from)?;
    let root = Some(py_strip(&toplevel.stdout)).filter(|root| toplevel.code == 0 && !root.is_empty()).map(PathBuf::from);
    let head = match &root {
        Some(root) => {
            let output = ctx.git.run_fresh(root, &["rev-parse", "HEAD"], &[], None).map_err(EngineError::from)?;
            Some(py_strip(&output.stdout).to_string()).filter(|head| output.code == 0 && !head.is_empty())
        }
        None => None,
    };
    for target in targets {
        if head.as_deref() != Some(target.sha.as_str()) {
            return Ok(refuse(ctx, &refuse_head_pin(head.as_deref(), &target.sha)));
        }
    }
    let root = root.expect("HEAD 를 얻었으면 뿌리도 얻었다");
    with_clean_ctx(ctx, |clean| {
        let status = clean.git.run_fresh(&root, &["status", "--porcelain", "--untracked-files=normal"], &[], None).map_err(EngineError::from)?;
        if status.code != 0 {
            return Ok(refuse(clean, &refuse_clean_unknown()));
        }
        if !status.stdout.is_empty() {
            return Ok(refuse(clean, &refuse_dirty_tree()));
        }
        clean.out.err_line(&self_test_start(&display(&root)));
        let (passed, exit) = check_or_run(clean, &root)?;
        if !passed {
            return Ok(refuse(clean, &refuse_self_test_failed(exit.code(), repo)));
        }
        Ok(Exit::Success)
    })
}

/// G2 판정 — 물려받은 환경(git 이 준 `GIT_DIR`·`GIT_INDEX_FILE`)의 현재 브랜치. HEAD 의 전체 ref 에서 `refs/heads/` 를 뗀 이름으로
/// 판정한다(짧은 이름은 같은 이름의 태그가 있으면 `heads/<이름>` 이 되어 보호 목록과 맞지 않는다, F-001). 종료 코드 1 은 브랜치 없는
/// HEAD, 0 인데 접두가 없거나 뗀 이름이 비면 엔진 오류, 그 밖 종료 코드도 엔진 오류다.
pub(crate) fn run_pre_commit(ctx: &Ctx, repo: &str) -> Result<Exit, PmError> {
    let repo = checked_repo(repo)?;
    let args = ["symbolic-ref", "-q", "HEAD"];
    let output = ctx.git.run_fresh(ctx.cwd, &args, &[], None).map_err(EngineError::from)?;
    let reference = py_strip(&output.stdout);
    let branch = match output.code {
        0 => match reference.strip_prefix(SYMREF_BRANCH_PREFIX).filter(|name| !name.is_empty()) {
            Some(name) => Some(name.to_string()),
            None => {
                return Err(EngineError::new(
                    "값 오류",
                    format!("git symbolic-ref -q HEAD 가 브랜치 ref 가 아닌 값을 냈다: {}", py_repr_str(reference)),
                )
                .into())
            }
        },
        SYMBOLIC_REF_DETACHED => None,
        _ => return Err(pm_infra::git::called_process_error(ctx.cwd, &args, &output).into()),
    };
    let allowed = switched_on(ctx.env, ALLOW_PROTECTED_COMMIT);
    let Some(branch) = branch else {
        return Ok(if allowed { Exit::Success } else { refuse(ctx, &refuse_branchless_commit()) });
    };
    if !protected_list(ctx, repo)?.contains(&branch) || allowed {
        return Ok(Exit::Success);
    }
    Ok(refuse(ctx, &refuse_protected_commit(&branch)))
}

/// 올리는 것이 `pm` 이 만든 기록 커밋 하나뿐인가.
fn is_own_record(ctx: &Ctx, refs: &[u8]) -> Result<bool, PmError> {
    let refs = String::from_utf8_lossy(refs);
    let mut commits = refs.lines().filter(|line| !line.is_empty()).map(|line| line.split(' ').nth(1).unwrap_or_default());
    match (commits.next(), commits.next()) {
        (Some(commit), None) => is_own_push(&ctx.home, commit),
        _ => Ok(false),
    }
}

/// G3 판정 — 깨끗한 Env 로 홈 뿌리의 `regression check || run` 과 `lint --blocking`. `pm` 이 만든 기록 커밋은 바로 통과한다.
pub(crate) fn run_home_pre_push(ctx: &Ctx, refs: &[u8]) -> Result<Exit, PmError> {
    if is_own_record(ctx, refs)? {
        return Ok(Exit::Success);
    }
    with_clean_ctx(ctx, |clean| {
        if !check_or_run(clean, &clean.home.root)?.0 {
            return Ok(Exit::Rejected);
        }
        if !engine_step(clean, cmd_lint(clean, &LintArgs { blocking: true }))?.0 {
            return Ok(Exit::Rejected);
        }
        Ok(Exit::Success)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 하위 명령 셋의 인자 해석(설계 14장 P6).
    #[test]
    fn hook_git_parses_the_three_subcommands() {
        let parse = |args: &[&str]| crate::cli::parse(std::iter::once("pm").chain(args.iter().copied()).map(Into::into));
        let cases = [
            (&["--home", "h", "hook", "git", "pre-push", "--repo", "code"][..], HookGitCommand::PrePush { repo: "code".into() }),
            (&["hook", "git", "pre-commit", "--repo", "c-1"][..], HookGitCommand::PreCommit { repo: "c-1".into() }),
            (&["hook", "git", "home-pre-push"][..], HookGitCommand::HomePrePush),
        ];
        for (args, want) in cases {
            match parse(args).map(|invocation| invocation.command) {
                Ok(PmCommand::Hook(HookCommand::Git(got))) => assert_eq!(got, want),
                _ => panic!("{args:?}"),
            }
        }
        for broken in [&["hook", "git", "pre-push"][..], &["hook", "git"][..], &["hook"][..], &["hook", "git", "home-pre-push", "x"][..]] {
            assert!(parse(broken).is_err(), "{broken:?}");
        }
        assert!(checked_repo("../x").is_err());
        assert!(checked_repo("code").is_ok());
    }
}
