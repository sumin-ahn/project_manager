//! `pm board lint` / `pm board refresh` (Python `cli/board_lint.cmd_lint`·`cli/board_dispatch.cmd_refresh`).
//!
//! `lint` 는 읽기 명령이라 첫 줄 `대상 저장소: …` 를 쓰고 검사 27개 뒤에 남은 채택자 lint 훅 파일마다 차단 finding 을 더한다
//! (훅은 실행하지 않는다). `--blocking` 의 pre-push 훅 낡음 검사는 7단계로 미뤘다. `refresh` 는 대시보드(`board.md`)를 다시
//! 쓰고 lint 건수만 표준 오류 한 줄로 알린다(훅 파일은 세지 않는다).

use crate::board::read_home;
use crate::cli::LintArgs;
use pm_core::exit::{Exit, PmError};
use pm_core::lint_report::{refresh_count_line, render_lint_report};
use pm_core::ticket_lint::fix_lines;
use pm_infra::board_dashboard::{refresh_board, BOARD_FILE_NAME};
use pm_infra::ctx::Ctx;
use pm_infra::paths::{rel_to_repo, wiki_dir};
use pm_infra::ticket_lint::{lint_tickets, removed_lint_hook_findings, LintCtx};

/// `cmd_lint` — 0건이면 0, 차단 아님 모드는 있으면 1, `--blocking` 은 차단 종류가 있을 때만 1.
pub fn cmd_lint(ctx: &Ctx, args: &LintArgs) -> Result<Exit, PmError> {
    let home = read_home(&ctx.home, "lint", ctx.out)?;
    let lint = LintCtx::new(&home, ctx.env, ctx.out, ctx.git);
    let mut findings = lint_tickets(&lint)?;
    findings.extend(removed_lint_hook_findings(&home)?);
    let report = render_lint_report(&findings, args.blocking);
    report.stdout.iter().chain(&fix_lines(&findings)).for_each(|line| ctx.out.line(line));
    Ok(if report.exit == 0 { Exit::Success } else { Exit::Rejected })
}

/// `cmd_refresh` — 대시보드를 다시 쓰고, lint 가 있으면 건수 한 줄. 종료 0.
pub fn cmd_refresh(ctx: &Ctx) -> Result<Exit, PmError> {
    let home = &ctx.home;
    refresh_board(home, ctx.clock, ctx.out)?;
    ctx.out.line(&format!("board refreshed: {}", rel_to_repo(home, &wiki_dir(home).join(BOARD_FILE_NAME))));
    let lint = LintCtx::new(home, ctx.env, ctx.out, ctx.git);
    if let Some(line) = refresh_count_line(lint_tickets(&lint)?.len()) {
        ctx.out.err_line(&line);
    }
    Ok(Exit::Success)
}
