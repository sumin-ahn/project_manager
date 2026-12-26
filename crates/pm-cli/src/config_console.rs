//! 인자 없는 `pm config`(표준 입력·출력이 모두 단말)의 대화형 콘솔 (Python `cli/config_console.py`, R6-07 설계 11.2절).
//!
//! 상태(areas.md 저장소 행, 대여 기록 슬롯 행)를 그리고 메뉴로 동작을 받아, 동작마다 다시 그린다. 동작은 기존 처리 함수(`repo add`,
//! `worktree add`, 모델 안내, `pm update`)에 맡기고 그 종료 코드는 읽지 않으며 오류는 그대로 올린다. 출력 바이트는 Python 판과 같다.
//! 입력은 한 줄씩 읽어 끝 `\n`(과 그 앞 `\r`)만 뗀다. EOF 는 어느 묻기에서든 `\n콘솔 종료.` 와 0, 읽기 오류·UTF-8 아님은 엔진 오류다.
//! Ctrl+C 처리기는 걸지 않는다(D2). Python 과 다르게 `[u]` 가 실행 파일을 바꿨으면 안내 줄과 그 종료 코드로 끝난다(D3).

use crate::config_cli::{RepoAddArgs, WorktreeAddArgs, FACADE_PROG};
use crate::config_verify::{describe, UNSET_LABEL};
use pm_core::areas_rules::row_get;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_infra::ctx::Ctx;
use pm_infra::engine_update::{EngineUpdateOptions, UpdateRun};
use pm_infra::lease_store::session_name;
use pm_infra::pool_store::list_leases;
use pm_infra::stores::areas_rows;
use pm_infra::verification::effective_for;
use pm_pycompat::pyfmt::py_repr_str;
use std::collections::BTreeMap;
use std::io::BufRead;

/// 메뉴 줄(Python `_CONSOLE_MENU`, 앞 빈 줄과 함께 찍는다).
const CONSOLE_MENU: &str = "메뉴: [r] repo 추가 · [w] worktree 추가 · [m] 위임 모델 안내 · [u] 엔진 갱신 · [s] 새로고침 · [q] 종료";
const MENU_PROMPT: &str = "선택: ";
const QUIT_LINE: &str = "콘솔 종료.";
const REPLACED_LINE: &str = "콘솔 종료 — 엔진 실행 파일이 바뀌었다. pm config 로 콘솔을 다시 연다.";

/// 콘솔 동작 — 실행은 기존 처리 함수를 부르고, 시험은 받은 인자를 적는다.
pub trait ConsoleActions {
    fn repo_add(&self, ctx: &Ctx, args: &RepoAddArgs) -> Result<(), PmError>;
    fn worktree_add(&self, ctx: &Ctx, args: &WorktreeAddArgs) -> Result<(), PmError>;
    fn models(&self, ctx: &Ctx) -> Result<(), PmError>;
    fn update(&self, ctx: &Ctx) -> Result<UpdateRun, PmError>;
}

/// 실행 파일의 동작 — `pm config repo add`, `pm config worktree add`, 모델 안내, 인자 없는 `pm update`.
pub(crate) struct CommandActions;

impl ConsoleActions for CommandActions {
    fn repo_add(&self, ctx: &Ctx, args: &RepoAddArgs) -> Result<(), PmError> {
        crate::config_repo::repo_add(ctx, args).map(drop)
    }

    fn worktree_add(&self, ctx: &Ctx, args: &WorktreeAddArgs) -> Result<(), PmError> {
        crate::config_slots::worktree_add(ctx, args).map(drop)
    }

    fn models(&self, ctx: &Ctx) -> Result<(), PmError> {
        crate::config_models::delegate_model_guidance(ctx)
    }

    fn update(&self, ctx: &Ctx) -> Result<UpdateRun, PmError> {
        crate::update::run_reporting(ctx, &EngineUpdateOptions::default())
    }
}

/// 동작 하나의 끝.
enum Step {
    /// 다시 그리고 계속.
    Again,
    /// 이 종료 코드로 끝(EOF 의 `\n콘솔 종료.` 는 이미 썼다).
    End(Exit),
}

/// 콘솔 진입 — 그리기, 메뉴, 동작, 다시 그리기.
pub fn run_console(ctx: &Ctx, input: &mut dyn BufRead, actions: &dyn ConsoleActions) -> Result<Exit, PmError> {
    render_state(ctx)?;
    loop {
        ctx.out.line("");
        ctx.out.line(CONSOLE_MENU);
        let Some(choice) = ask(ctx, input, MENU_PROMPT)? else { return Ok(quit_on_eof(ctx)) };
        let choice = choice.trim().to_lowercase();
        let step = match choice.as_str() {
            "q" => {
                ctx.out.line(QUIT_LINE);
                return Ok(Exit::Success);
            }
            "s" => {
                render_state(ctx)?;
                continue;
            }
            "r" => repo_add(ctx, input, actions)?,
            "w" => worktree_add(ctx, input, actions)?,
            "m" => {
                actions.models(ctx)?;
                Step::Again
            }
            "u" => update(ctx, actions)?,
            "" => continue,
            other => {
                ctx.out.line(&format!("  (알 수 없는 선택 {} — r/w/m/u/s/q 중 하나)", py_repr_str(other)));
                continue;
            }
        };
        match step {
            Step::Again => render_state(ctx)?,
            Step::End(exit) => return Ok(exit),
        }
    }
}

/// EOF — 빈 줄과 `콘솔 종료.`, 0.
fn quit_on_eof(ctx: &Ctx) -> Exit {
    ctx.out.line("");
    ctx.out.line(QUIT_LINE);
    Exit::Success
}

/// 묻고 한 줄 읽기 — EOF 면 None. 끝 `\n` 과 그 앞 `\r` 만 뗀다.
fn ask(ctx: &Ctx, input: &mut dyn BufRead, prompt: &str) -> Result<Option<String>, PmError> {
    ctx.out.prompt(prompt);
    let mut line = String::new();
    let read = input.read_line(&mut line).map_err(|error| EngineError::new("OS 오류", format!("콘솔 입력을 읽지 못했다: {error}")))?;
    if read == 0 {
        return Ok(None);
    }
    if let Some(stripped) = line.strip_suffix('\n') {
        line = stripped.strip_suffix('\r').unwrap_or(stripped).to_string();
    }
    Ok(Some(line))
}

/// `[r]` — 이름·git URL·base 를 받아 `repo add`. 빈 이름·URL 은 취소, 빈 base 는 기본 브랜치(None).
fn repo_add(ctx: &Ctx, input: &mut dyn BufRead, actions: &dyn ConsoleActions) -> Result<Step, PmError> {
    let Some(name) = ask(ctx, input, "repo 이름 (= prefix): ")? else { return Ok(Step::End(quit_on_eof(ctx))) };
    let name = name.trim().to_string();
    if name.is_empty() {
        ctx.out.line("  (repo 이름 비어 있음 — 취소)");
        return Ok(Step::Again);
    }
    let Some(git) = ask(ctx, input, "git URL: ")? else { return Ok(Step::End(quit_on_eof(ctx))) };
    let git = git.trim().to_string();
    if git.is_empty() {
        ctx.out.line("  (git URL 비어 있음 — 취소)");
        return Ok(Step::Again);
    }
    let Some(base) = ask(ctx, input, "base 브랜치 (빈 입력 = 기본 브랜치 사용): ")? else { return Ok(Step::End(quit_on_eof(ctx))) };
    let base = Some(base.trim().to_string()).filter(|base| !base.is_empty());
    actions.repo_add(ctx, &RepoAddArgs { name, git: Some(git), owner: None, user: None, base, protected: None })?;
    Ok(Step::Again)
}

/// `[w]` — repo 와 그 이름 다시 입력(사용자 승인 확인)을 받아 `worktree add --user-ack <repo>`.
fn worktree_add(ctx: &Ctx, input: &mut dyn BufRead, actions: &dyn ConsoleActions) -> Result<Step, PmError> {
    let Some(repo) = ask(ctx, input, "슬롯을 만들 repo 이름: ")? else { return Ok(Step::End(quit_on_eof(ctx))) };
    let repo = repo.trim().to_string();
    if repo.is_empty() {
        ctx.out.line("  (repo 이름 비어 있음 — 취소)");
        return Ok(Step::Again);
    }
    let prompt = format!("사용자 승인 확인 — 생성할 repo 이름 {}을 다시 입력: ", py_repr_str(&repo));
    let Some(confirmation) = ask(ctx, input, &prompt)? else { return Ok(Step::End(quit_on_eof(ctx))) };
    if confirmation.trim() != repo {
        ctx.out.line("  [중단] repo 재입력이 일치하지 않아 슬롯 생성을 취소했습니다.");
        return Ok(Step::Again);
    }
    actions.worktree_add(ctx, &WorktreeAddArgs { repo: repo.clone(), readonly: false, task: None, user_ack: Some(repo), folders: None, branch: None })?;
    Ok(Step::Again)
}

/// `[u]` — 인자 없는 `pm update`. 실행 파일을 바꿨으면 안내 줄과 그 종료 코드로, Ctrl+C 로 끝났으면 130 으로 끝낸다(D3).
fn update(ctx: &Ctx, actions: &dyn ConsoleActions) -> Result<Step, PmError> {
    let run = actions.update(ctx)?;
    if run.replaced {
        ctx.out.line(REPLACED_LINE);
        return Ok(Step::End(run.exit));
    }
    if run.exit == Exit::Interrupted {
        return Ok(Step::End(Exit::Interrupted));
    }
    Ok(Step::Again)
}

/// 상태 한 번 — 빈 줄, 머리 줄, 저장소, 슬롯.
fn render_state(ctx: &Ctx) -> Result<(), PmError> {
    ctx.out.line("");
    let session = session_name(&ctx.home, ctx.env, None)?;
    ctx.out.line(&format!("# pm config 콘솔 — 세션: {}", session.as_deref().unwrap_or("(비바인딩)")));
    render_repos(ctx)?;
    render_slots(ctx)
}

/// 비지 않은 칸 값(Python `row.get(k) or 기본`).
fn cell<'r>(row: &'r [(String, String)], key: &str) -> Option<&'r str> {
    row_get(row, key).filter(|value| !value.is_empty())
}

/// areas.md 저장소 행.
fn render_repos(ctx: &Ctx) -> Result<(), PmError> {
    ctx.out.line("## repos (areas.md per-repo 레지스트리):");
    let rows = areas_rows(&ctx.home)?;
    if rows.is_empty() {
        ctx.out.line("  (등록된 repo 없음 — [r] 로 추가하라)");
        return Ok(());
    }
    for row in &rows {
        let name = cell(row, "repo").or_else(|| cell(row, "prefix")).unwrap_or("(?)");
        ctx.out.line(&format!(
            "  - {name} · prefix={} · git={} · verify={} · owner={} · base={}",
            cell(row, "prefix").unwrap_or("-"),
            cell(row, "git").unwrap_or("-"),
            cell(row, "verify").unwrap_or(UNSET_LABEL),
            cell(row, "owner").unwrap_or("-"),
            cell(row, "base").unwrap_or("(bare HEAD)"),
        ));
    }
    Ok(())
}

/// 대여 기록 슬롯 행과 적용 검증 값. 틀린 저장 값은 위치와 고치는 명령이 붙은 엔진 오류로 멈춘다(잡지 않는다).
fn render_slots(ctx: &Ctx) -> Result<(), PmError> {
    ctx.out.line("## slots (worktree 풀 대여):");
    let leases = list_leases(&ctx.home)?;
    if leases.is_empty() {
        ctx.out.line("  (슬롯 없음 — [w] 로 추가하라)");
        return Ok(());
    }
    let mut repo_verify: BTreeMap<String, Option<String>> = BTreeMap::new();
    for row in areas_rows(&ctx.home)? {
        repo_verify.entry(row_get(&row, "repo").unwrap_or_default().to_string()).or_insert_with(|| cell(&row, "verify").map(str::to_string));
    }
    for lease in &leases {
        let resolved = effective_for(lease, repo_verify.get(&lease.repo).cloned().flatten().as_deref())
            .map_err(EngineError::from)?;
        ctx.out.line(&format!(
            "  - {} · repo={} · verify={} · state={} · session={}",
            lease.slot,
            lease.repo,
            describe(&resolved),
            lease.state,
            if lease.session.is_empty() { "-" } else { &lease.session }
        ));
    }
    ctx.out.line(&format!("  검증 방법 보기·정하기: {FACADE_PROG} verify <repo 또는 work/<repo>_<N>> [<값>]"));
    Ok(())
}
