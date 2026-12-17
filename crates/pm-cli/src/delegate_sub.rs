//! `pm delegate` 하위 명령 분기와 `lint`·`changelog material` (Python `cli/delegate_run.main` 의 첫 토큰 분기, `cli/delegate_cmd._cmd_lint`·
//! `_cmd_changelog`). 하위 명령마다 처리 함수는 `delegate_ticket`·`delegate_review`·`delegate_raw` 에 있다.
//!
//! 진입 홈은 `pm` 이 현재 폴더 위로 찾거나 `--home` 으로 받은 홈이다(D16, Python 은 엔진 사본의 홈). 소유 PM 홈은 진입 홈 저장소의
//! 대여 기록 주인이고 board·기록·설정은 그 홈의 것을 읽는다. Ctrl+C 처리기는 `ticket prepare|collect|abandon`·`rounds resolve`·`pm config delegate
//! models` 진입이 한 번 걸고, 깃발이 선 뒤에는 어느 갈래로 끝나든 앞 오류 글을 쓰고 종료 130 이다. 조회만 하는 명령은 처리기를 걸지 않는다.

use crate::delegate_sub_cli::DelegateSub;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::home::Home;
use pm_infra::ctx::Ctx;
use pm_infra::delegate_changelog::{changelog_code_checkout, changelog_material, changelog_since_instant, render_changelog_material, ChangelogError};
use pm_infra::out::Out;
use pm_infra::paths::{home_at, resolve_pm_home_for_repo, PathError};
use pm_infra::process::InterruptGuard;
use pm_infra::stores::{local_config, ConfError};
use std::path::{Path, PathBuf};

const OS_ERROR_TYPE: &str = "OSError";

/// `pm delegate <하위 명령>` 실행.
pub(crate) fn run_delegate_sub(ctx: &Ctx, command: &DelegateSub) -> Result<Exit, PmError> {
    match command {
        DelegateSub::TicketPrepare(args) => interruptible(ctx, |guard| crate::delegate_ticket::prepare(ctx, args, guard)),
        DelegateSub::TicketCollect { copy, cwd } => interruptible(ctx, |_| crate::delegate_ticket::collect(ctx, copy, cwd)),
        DelegateSub::TicketAbandon(args) => interruptible(ctx, |_| crate::delegate_ticket::abandon(ctx, args)),
        DelegateSub::TicketCopies { ticket, uncollected } => crate::delegate_ticket::copies(ctx, ticket.as_deref(), *uncollected),
        DelegateSub::Raw(args) => crate::delegate_raw::raw_list(ctx, args),
        DelegateSub::RawClose(args) => crate::delegate_raw::raw_close(ctx, args),
        DelegateSub::RoundsResolve { cluster, identity } => {
            interruptible(ctx, |guard| crate::delegate_review::rounds_resolve(ctx, cluster, Some(identity), &|| guard.interrupted()))
        }
        DelegateSub::Review { kind, target } => crate::delegate_review::review(ctx, kind, target),
        DelegateSub::Lint => lint(ctx),
        DelegateSub::ChangelogMaterial { since } => changelog(ctx, since),
    }
}

/// 엔진 오류·거절 글을 표준 오류에.
pub(crate) fn print_error(out: &Out, error: &PmError) {
    match error {
        PmError::Reject(text) => out.err_line(text),
        PmError::Engine(error) => {
            out.flush();
            for line in error.lines() {
                out.err_line(&line);
            }
        }
    }
}

/// Ctrl+C 처리기를 한 번 걸고 `body` 를 돌린다. 깃발이 섰으면 어느 갈래로 끝나든(오류면 그 글을 쓰고) 130 — 종료 코드를 정하는
/// 한 자리다.
pub(crate) fn interruptible(ctx: &Ctx, body: impl FnOnce(&InterruptGuard) -> Result<Exit, PmError>) -> Result<Exit, PmError> {
    let guard = InterruptGuard::install().map_err(|error| EngineError::new(OS_ERROR_TYPE, error.to_string()))?;
    let result = body(&guard);
    if !guard.interrupted() {
        return result;
    }
    if let Err(error) = &result {
        print_error(ctx.out, error);
    }
    Ok(Exit::Interrupted)
}

/// `home.local_dir.parent.parent` — 진입 홈 저장소 뿌리(풀지 않은 값).
pub(crate) fn entry_root(home: &Home) -> PathBuf {
    home.local_dir.parent().and_then(Path::parent).map_or_else(|| home.root.clone(), Path::to_path_buf)
}

/// 소유 PM 홈 해소 실패(Python 이 잡지 않는 `RuntimeError` 꼴)를 그 이름의 엔진 오류로.
pub(crate) fn path_error(error: PathError) -> PmError {
    let kind = error.type_name().to_string();
    match error {
        PathError::Engine(error) => error.into(),
        PathError::PmHome(inner) => EngineError::new(kind, inner.0).into(),
        PathError::TargetRepo(inner) => EngineError::new(kind, inner.0).into(),
    }
}

/// `pm_paths.home_at(home.root, pm_home=owner, board_root=_board_root_at(owner))` — 진입 홈 뿌리에 소유 PM 홈의 기록·설정·board.
pub(crate) fn owner_home(ctx: &Ctx, owner: &Path) -> Result<Home, PmError> {
    let board = home_at(owner, None, None)?.board_root;
    Ok(home_at(&ctx.home.root, Some(owner), Some(&board))?)
}

/// 진입 홈 저장소의 소유 PM 홈(`resolve_pm_home_for_repo(home.local_dir.parent.parent)`)과 그 홈.
pub(crate) fn entry_owner(ctx: &Ctx) -> Result<(PathBuf, Home), PmError> {
    let owner = resolve_pm_home_for_repo(&entry_root(&ctx.home)).map_err(path_error)?;
    let home = owner_home(ctx, &owner)?;
    Ok((owner, home))
}

/// 홈만 바꾼 실행 맥락.
pub(crate) fn rehomed<'a>(ctx: &Ctx<'a>, home: Home) -> Ctx<'a> {
    Ctx { home, cwd: ctx.cwd, env: ctx.env, git: ctx.git, out: ctx.out, clock: ctx.clock }
}

/// `local.conf` 읽기 — 읽기·디코드 실패는 그 Python 예외 이름의 엔진 오류다.
pub(crate) fn conf_of(home: &Home) -> Result<Vec<(String, String)>, PmError> {
    local_config(home).map_err(|error| match error {
        ConfError::Fs(error) => EngineError::from(error).into(),
        other => EngineError::new(other.type_name(), other.to_string()).into(),
    })
}

/// `pm delegate lint` — 동일-모델 dev/reviewer 경고(막지 않음, 늘 종료 0). 진입 홈의 `local.conf` 를 본다.
fn lint(ctx: &Ctx) -> Result<Exit, PmError> {
    let conf = conf_of(&ctx.home)?;
    let findings = pm_core::model_lint::lint_same_model(&conf);
    if findings.is_empty() {
        ctx.out.line("delegate lint: 동일-모델 dev/reviewer 경고 없음(설정 일치).");
        return Ok(Exit::Success);
    }
    for (_label, detail) in findings {
        ctx.out.err_line(&format!("경고: {detail}"));
    }
    Ok(Exit::Success)
}

/// `pm delegate changelog material --since <rev>` — 완료 티켓 재료를 표준 출력에(board 를 바꾸지 않는다).
fn changelog(ctx: &Ctx, since: &str) -> Result<Exit, PmError> {
    let (_owner, home) = entry_owner(ctx)?;
    let owner_ctx = rehomed(ctx, home);
    let materials = (|| -> Result<_, ChangelogError> {
        let conf = conf_of(&owner_ctx.home)?;
        let checkout = changelog_code_checkout(&owner_ctx.home, &conf)?;
        let since = changelog_since_instant(&owner_ctx, &checkout, since)?;
        changelog_material(&owner_ctx.home, since)
    })();
    match materials {
        Ok(materials) => {
            let rendered = render_changelog_material(&materials);
            if !rendered.is_empty() {
                ctx.out.text(&rendered);
            }
            Ok(Exit::Success)
        }
        Err(ChangelogError::Refused(error)) => {
            ctx.out.err_line(&format!("오류: changelog material 실패: {error}"));
            Ok(Exit::Rejected)
        }
        Err(ChangelogError::Engine(error)) => Err(error.into()),
    }
}
