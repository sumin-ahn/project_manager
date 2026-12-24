//! `pm board verified-at-repin` — 현재-진실 문서를 소유 저장소의 full OID 로 재핀 (Python `cli/board_repin.py`).
//!
//! 차례: 소유 저장소 해소 → `--sha` 검증(HEAD 선조 고정 커밋) 또는 HEAD 조회 → `freshness_pin::repin_verified_at` → 상태 줄·요약.
//! Python 판과 다른 곳: git 실행 실패·시간 초과는 HEAD 조회 실패 rc 1 이 아니라 엔진 오류다(R5-02 다른 동작 22).

use crate::record::record;
use crate::cli::RepinArgs;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_infra::doc_git::Pin;
use pm_infra::doc_page_store::Owner;
use pm_infra::freshness_lint::{freshness_owner_repo, DocCtx};
use pm_infra::freshness_pin::{repin_verified_at, shown_path, RepinState};
use pm_infra::ctx::Ctx;
use pm_infra::record_push::{Edits, Place, Planned};
use pm_infra::git::BOARD_GIT_TIMEOUT;
use pm_pycompat::pyfmt::py_strip;
use std::path::Path;

/// `_repo_head_sha` — 0 아닌 종료와 빈 출력은 None. git 실행 실패는 엔진 오류.
fn repo_head_sha(ctx: &Ctx, repo: &Path) -> Result<Option<String>, EngineError> {
    let output = ctx.git.run(repo, &["rev-parse", "HEAD"], &[], Some(BOARD_GIT_TIMEOUT))?;
    if output.code != 0 {
        return Ok(None);
    }
    Ok(Some(py_strip(&output.stdout).to_string()).filter(|sha| !sha.is_empty()))
}

/// 검사 단계의 오류 상태.
fn validation_error(state: &RepinState) -> bool {
    matches!(state, RepinState::ErrorRead(_) | RepinState::ErrorNoFrontmatter | RepinState::ErrorYaml(_) | RepinState::ErrorEnumeration(_))
}

/// `cmd_verified_at_repin`.
pub(crate) fn cmd_verified_at_repin(ctx: &Ctx, args: &RepinArgs) -> Result<Exit, PmError> {
    let owner = args.repo.as_str();
    let doc = DocCtx::new(&ctx.home, ctx.env, ctx.out, ctx.git);
    let owner_repo = match freshness_owner_repo(&doc, &Owner::Text(owner.to_string()))? {
        Ok(repo) => repo,
        Err(reason) => {
            ctx.out.err_line(&format!("verified-at-repin: 소유 repo 미해소 — {reason}"));
            return Ok(Exit::Rejected);
        }
    };
    let requested = py_strip(args.sha.as_deref().unwrap_or(""));
    let sha = if requested.is_empty() {
        match repo_head_sha(ctx, &owner_repo)? {
            Some(sha) => sha,
            None => {
                ctx.out.err_line(&format!("verified-at-repin: {owner} repo HEAD 조회 실패 — 기준 sha 미정."));
                return Ok(Exit::Rejected);
            }
        }
    } else {
        match doc.git.pin(&owner_repo, requested)? {
            Pin::Ok(full) => full,
            _ => {
                ctx.out.err_line(&format!("verified-at-repin: --sha {requested} 가 {owner} repo의 HEAD 선조 commit으로 검증되지 않는다 — 기록 중단."));
                return Ok(Exit::Rejected);
            }
        }
    };
    if args.dry_run {
        return Ok(match repin_plan(ctx, &mut Edits::in_repo(&ctx.home.root), args, &sha)? {
            Planned::Stop(exit) => exit,
            Planned::Go { done, .. } => {
                ctx.out.line(&done);
                Exit::Success
            }
        });
    }
    record(ctx, Place::Home, &mut |ctx, edits| repin_plan(ctx, edits, args, &sha))
}

/// 재핀 편집과 문서마다의 상태 줄. 검사가 하나라도 걸리면 멈춘다.
fn repin_plan(ctx: &Ctx, edits: &mut Edits, args: &RepinArgs, sha: &str) -> Result<Planned<String>, PmError> {
    let owner = args.repo.as_str();
    let doc = DocCtx::new(&ctx.home, ctx.env, ctx.out, ctx.git);
    let results = repin_verified_at(&doc, edits, sha, owner, args.dry_run, args.pages.as_deref())?;
    if results.is_empty() {
        ctx.out.line("verified-at-repin: 대상 문서 없음 (architecture.md·status.md·covers domain 부재).");
        return Ok(Planned::Stop(Exit::Success));
    }
    let prefix = if args.dry_run { "[dry-run] " } else { "" };
    let shown: Vec<(String, &RepinState)> = results.iter().map(|(path, state)| (shown_path(&ctx.home.root, path), state)).collect();
    for (path, state) in &shown {
        let line = format!("{prefix}{state}: {path} → repo={owner}, verified_at={sha}");
        if state.is_error() {
            ctx.out.err_line(&line);
        } else {
            ctx.out.line(&line);
        }
    }
    let validation: Vec<String> = shown.iter().filter(|(_, state)| validation_error(state)).map(|(path, state)| format!("{path}({state})")).collect();
    if !validation.is_empty() {
        ctx.out.err_line(&format!("verified-at-repin: 전 대상 검증 실패 — 무변경·재핀 중단: {}", validation.join(", ")));
        return Ok(Planned::Stop(Exit::Rejected));
    }
    let updated = shown.iter().filter(|(_, state)| **state == RepinState::Updated).count();
    Ok(Planned::Go { message: format!("verified-at-repin {owner}"), done: format!("{prefix}{updated}개 문서 재핀 (소유 repo={owner}, verified_at={sha}).") })
}
