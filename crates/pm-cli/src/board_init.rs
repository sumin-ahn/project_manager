//! `pm board init` — 클론마다 한 번의 준비: 등록부 행, local.conf, pm_state, board submodule 설정 (Python `cli/board_init.py`).
//!
//! 확인과 거절은 모두 등록부·local.conf 쓰기보다 앞선다. 등록부의 변경은 올린 뒤에 이 PC 에 남는다. PM 홈 pre-push 훅(`pm` 을 부르는 짧은 훅 파일)은 자기 `.git` 의 훅 폴더에 쓴다(R7-06). `runtime.py` 줄은 쓰지 않는다(P4). Python 판과 다른 곳:
//! local.conf 를 읽지 못하면(UTF-8 아님 등) 등록부를 바꾸기 전에 멈추고(D7), 첫 행 좌표나 같은 저장소 행을 구할 때 홈이 자기 git 저장소의 최상위가
//! 아니면 거절하며(D5), submodule 설정 실패는 엔진 오류다(D8).

use crate::record::record;
use crate::cli::InitArgs;
use crate::task_args::actor_session_override;
use pm_core::areas_rules::{row_get, validate_repo_name, AREAS_CELL_BREAKERS, SELF_COORDINATES_UNKNOWN};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::git_hook_rules::HOME_HOOK_INSTALLED;
use pm_core::ticket_access::AreaRow;
use pm_core::ticket_rules::validate_prefix;
use pm_infra::areas_store::{
    append_row, id_prefix, registered_prefixes, require_home_git_top, self_repo_coordinates, set_cell, NewAreaRow,
};
use pm_infra::board_git::{self, configure_board_submodule};
use pm_infra::clock::today_local;
use pm_infra::conf_lint::lint_local_conf_keys;
use pm_infra::conf_store::write_init_local_conf;
use pm_infra::ctx::Ctx;
use pm_infra::git_hooks::install_home_hook;
use pm_infra::fs::{board_lock, is_absent, read_text, write_atomic, FsError};
use pm_infra::lease_store::{leased_sessions, user_name};
use pm_infra::paths::{areas_file, display, leases_file, rel_to_repo, wiki_dir};
use pm_infra::prefix_registry::{require_prefix_user_ack, revalidate_prefix_user_ack};
use pm_infra::record_push::{Edits, Place, Planned};
use pm_infra::stores::{areas_rows, local_config};
use pm_infra::ticket_lint::LintCtx;
use pm_infra::verification::home_rows;
use pm_pycompat::pyfmt::{py_repr_str, py_strip};
use std::path::Path;

/// 완료 안내(`INIT_GUIDE`, Python 글 그대로). `{mode}`·`{id_line}` 자리를 채운다.
pub(crate) const INIT_GUIDE: &str = "─ init 완료 — 이 clone setup 끝 ({mode}) ─\n  3계층: 엔진(upstream) / 공유상태(main: board·status·log·ADR) / per-clone 로컬(pm_state·local.conf · git-ignored)\n  규칙: 내구 진실은 공유 채널에만 · pm_state 는 버려도 되는 로컬 · 공유 파일 직접 난편집 금지\n  ID:   {id_line}\n";
const PREFIX_SURFACE: &str = "board init --prefix";
const PM_STATE_FILE: &str = "pm_state.md";
const PM_STATE_TEMPLATE_FILE: &str = "pm_state.template.md";
const DATE_TOKEN: &str = "{{DATE}}";
/// 완료 안내가 카테고리 모호로 가는 등록 카테고리 수.
const AMBIGUOUS_CATEGORY_COUNT: usize = 2;
const NOTHING_WRITTEN: &str = "등록·conf 어떤 것도 쓰지 않았다";

/// 링크를 따라가는 있음 확인 — 없음·중간이 폴더 아님만 거짓, 그 밖의 OS 오류는 엔진 오류.
fn exists(path: &Path) -> Result<bool, EngineError> {
    match std::fs::metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if is_absent(&error) => Ok(false),
        Err(error) => Err(FsError::Io { error, path: Some(display(path)), path2: None }.into()),
    }
}

fn reject(text: String) -> PmError {
    PmError::Reject(text)
}

/// `_init_repo_name(home, args)` — `--repo` 또는 홈 폴더 이름. 비었거나 표를 깨면 거절, canonical 이 아니면 경고 한 줄 뒤 그대로.
fn init_repo_name(ctx: &Ctx, repo: Option<&str>) -> Result<String, PmError> {
    let folder = ctx.home.root.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let name = py_strip(repo.filter(|repo| !repo.is_empty()).unwrap_or(&folder)).to_string();
    if name.is_empty() || name.contains(AREAS_CELL_BREAKERS) {
        return Err(reject(format!(
            "[중단] areas.md 에 등록할 repo 이름을 유도할 수 없다 (후보 {}) — `--repo <repo>` 으로 명시하라 ({NOTHING_WRITTEN}).",
            py_repr_str(&name)
        )));
    }
    if !validate_repo_name(&name) {
        ctx.out.line(&format!(
            "  ⚠ 등록 repo 이름 {} 이 canonical 형식(`[A-Za-z0-9][A-Za-z0-9_-]*`)을 벗어난다 — 그대로 등록하지만, 폴더 이름(`<repo>_<N>`)과 `pm config repo` 조작이 읽기 어려워진다. `pm board init --repo <repo>` 으로 등록명을 지정할 수 있다.",
            py_repr_str(&name)
        ));
    }
    Ok(name)
}

/// `_registered_repo_names(rows)`.
fn registered_repo_names(rows: &[AreaRow]) -> String {
    rows.iter().filter_map(|row| row_get(row, "repo")).filter(|repo| !repo.is_empty()).collect::<Vec<_>>().join(", ")
}

/// `_unregistered_clone_notice` — 폴더 이름 행이 없는 클론의 알림(이 홈과 같은 저장소를 가리키는 행). 홈이 자기 git 저장소의
/// 최상위가 아니면 거절이다(D5).
fn unregistered_clone_notice(ctx: &Ctx, repo_name: &str, rows: &[AreaRow]) -> Result<String, PmError> {
    require_home_git_top(ctx.git, &ctx.home)?;
    let same = home_rows(ctx).map_err(crate::config_cmd::unhandled)?;
    let quoted = py_repr_str(repo_name);
    Ok(if same.is_empty() {
        format!(
            "repo {quoted} 행이 areas.md 에 없고 이 홈과 같은 저장소(git 주소)를 가리키는 행도 없다. 행을 더하지 않았다(등록된 repo 행: {}). 이 홈을 저장소로 등록하려면 pm config init --repo <이름> 을 실행한다.",
            registered_repo_names(rows)
        )
    } else {
        format!("repo {quoted} 행이 areas.md 에 없다. 이 홈과 같은 저장소(git 주소)를 가리키는 행: {}. 행을 더하지 않았다.", same.join(", "))
    })
}

/// `pm board init` — 등록부 행 등록, local.conf, pm_state, submodule 설정, 완료 안내. `importing` 은 `pm import` 안의 호출이다. 그때
/// board 를 떼지 않은 홈이면 등록부 파일만 쓴다(그 저장소의 커밋은 import 나 사용자가 한다).
pub(crate) fn board_init(ctx: &Ctx, args: &InitArgs, importing: bool) -> Result<Exit, PmError> {
    let requested = args.prefix.as_deref().filter(|prefix| !prefix.is_empty());
    let mut precheck = None;
    if let Some(prefix) = requested {
        if let Some(reason) = validate_prefix(prefix) {
            return Err(reject(format!("[중단] {reason}")));
        }
        precheck = Some(require_prefix_user_ack(&ctx.home, ctx.out, prefix, args.user_ack.as_deref(), PREFIX_SURFACE)?);
    }
    let owner_task = actor_session_override(ctx, args.task.as_deref())?;
    let repo_name = init_repo_name(ctx, args.repo.as_deref())?;
    let plan = |ctx: &Ctx, edits: &mut Edits| register(ctx, edits, args, requested, precheck.as_deref(), owner_task.as_deref(), &repo_name);
    if importing && !board_git::enabled(&ctx.home, ctx.env)? {
        let message = board_lock(&ctx.home, || {
            let mut edits = Edits::in_repo(&ctx.home.root);
            let message = plan(ctx, &mut edits)?;
            edits.write_files()?;
            Ok(message)
        })?;
        ctx.out.line(&message);
    } else {
        record(ctx, Place::Board, &mut |ctx, edits| Ok(Planned::Go { message: "init areas 등록".to_string(), done: plan(ctx, edits)? }))?;
    }
    write_init_local_conf(&ctx.home)?;
    ctx.out.line("✓ local.conf: ctx 비율 (세션·prefix 는 conf 키가 아니다 — 세션=슬롯 대여 기록 · prefix=areas.md)");
    for finding in lint_local_conf_keys(&LintCtx::new(&ctx.home, ctx.env, ctx.out, ctx.git))? {
        ctx.out.line(&format!("  ⚠ {}", finding.detail));
    }
    seed_pm_state(ctx)?;
    // 미설치면 사유를 `install_home_hook` 이 표준 오류에 남긴다 — 여기서는 설치한 자리를 밝힌다.
    if install_home_hook(ctx)? {
        ctx.out.line(HOME_HOOK_INSTALLED);
    }
    if configure_board_submodule(ctx.git, &ctx.home)? {
        ctx.out.line("✓ board submodule ignore=all 설정 (코드 git 누출 0)");
    }
    completion_guide(ctx, &repo_name)?;
    if leased_sessions(&leases_file(&ctx.home)).map_err(EngineError::from)?.is_empty() {
        ctx.out.err_line(
            "  ⚠ 이 홈은 아직 작업 폴더가 없다 — 귀속 조작(claim·complete)이 세션 미해소로 중단된다. `pm config worktree add <repo> --user-ack <repo>` 로 먼저 만들어라.",
        );
    }
    Ok(Exit::Success)
}

/// 다시 확인, local.conf 읽기 확인(D7), 행 판정과 등록부 편집. 행 판정 글을 돌려준다.
fn register(
    ctx: &Ctx,
    edits: &mut Edits,
    args: &InitArgs,
    requested: Option<&str>,
    precheck: Option<&str>,
    owner_task: Option<&str>,
    repo_name: &str,
) -> Result<String, PmError> {
    let prefix = match (requested, precheck) {
        (Some(requested), Some(precheck)) => {
            Some(revalidate_prefix_user_ack(&ctx.home, ctx.out, requested, args.user_ack.as_deref(), precheck, PREFIX_SURFACE)?)
        }
        _ => None,
    };
    // D7: local.conf 를 읽지 못하면 local.conf 쓰기가 멈추므로 등록부를 바꾸기 전에 같은 읽기로 멈춘다(Python 은 칸을 바꾼 뒤 멈춘다).
    local_config(&ctx.home).map_err(EngineError::from)?;
    let rows = areas_rows(&ctx.home)?;
    let own_rows: Vec<&AreaRow> = rows.iter().filter(|row| row_get(row, "repo") == Some(repo_name)).collect();
    let quoted = py_repr_str(repo_name);
    if own_rows.len() > 1 {
        return Err(reject(format!(
            "[중단] areas.md 에 repo {quoted} 행이 {}개다(중복) — 어느 행이 이 clone 인지 기계가 정할 수 없다. 한 행만 남기고 수동 정리한 뒤 다시 실행하라 ({}·`pm board lint` 의 areas-duplicate-repo 참조). {NOTHING_WRITTEN}.",
            own_rows.len(),
            rel_to_repo(&ctx.home, &areas_file(&ctx.home)?)
        )));
    }
    if let Some(prefix) = prefix.as_deref() {
        let folded = prefix.to_lowercase();
        if let Some(taken) = rows
            .iter()
            .find(|row| row_get(row, "prefix").unwrap_or_default().to_lowercase() == folded && row_get(row, "repo") != Some(repo_name))
        {
            return Err(reject(format!(
                "[중단] 카테고리 {} 는 이미 repo {} 행에 등록돼 있다 — 두 repo 가 같은 ID 네임스페이스를 나눠 쓰면 순번이 충돌한다. 다른 카테고리를 쓰거나 `pm board prefix rename` 으로 먼저 정리하라 ({NOTHING_WRITTEN}).",
                py_repr_str(prefix),
                py_repr_str(row_get(taken, "repo").unwrap_or_default())
            )));
        }
    }
    let own_row = own_rows.first().copied();
    let registered_cell = own_row.and_then(|row| row_get(row, "prefix")).map(py_strip).unwrap_or_default().to_string();
    let has_rows = rows.iter().any(|row| row_get(row, "repo").is_some_and(|repo| !repo.is_empty()));
    let named = args.repo.as_deref().is_some_and(|repo| !repo.is_empty());
    let message = if own_row.is_none() && has_rows && !named {
        if prefix.is_some() {
            return Err(reject(format!(
                "[중단] areas.md 에 이 폴더 이름({repo_name})의 행이 없다. 카테고리를 줄 행을 --repo <행 이름> 으로 지정하라(등록된 repo 행: {}). {NOTHING_WRITTEN}.",
                registered_repo_names(&rows)
            )));
        }
        unregistered_clone_notice(ctx, repo_name, &rows)?
    } else if own_row.is_none() {
        let area = args.area.as_deref().filter(|area| !area.is_empty());
        if let (Some(prefix), None) = (prefix.as_deref(), area) {
            return Err(reject(format!("새 prefix {} 등록엔 --area <설명> 필요.", py_repr_str(prefix))));
        }
        let owner = args.owner.as_deref().filter(|owner| !owner.is_empty()).or(owner_task).unwrap_or_default().to_string();
        let area_owner = user_name(&ctx.home, ctx.git, args.user.as_deref())?;
        // 첫 등록이 홈 폴더 이름 행이면 자기 좌표(git·base)를 함께 싣는다. 홈이 git 최상위가 아니면 거절이다(D5).
        let folder = ctx.home.root.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let first_row = !has_rows && repo_name == folder;
        let coordinates = if first_row { self_repo_coordinates(ctx.git, &ctx.home)? } else { None };
        let (git, base) = coordinates.clone().unwrap_or_default();
        append_row(
            edits,
            &ctx.home,
            &NewAreaRow {
                repo: repo_name,
                prefix: prefix.as_deref().unwrap_or_default(),
                git: &git,
                owner: &owner,
                base: &base,
                protected: "",
                area_owner: area_owner.as_deref().unwrap_or_default(),
            },
        )?;
        if first_row && coordinates.is_none() {
            ctx.out.err_line(SELF_COORDINATES_UNKNOWN);
        }
        format!(
            "✓ areas.md 등록: repo={repo_name} | prefix={} | owner={} | area_owner={} | git={} | base={}",
            prefix.as_deref().unwrap_or("(빈 칼럼 · none 카테고리)"),
            if owner.is_empty() { "(미상 — --owner·--task 미지정)" } else { &owner },
            area_owner.as_deref().unwrap_or("(미상 — local.conf identity.user= / git user.email 미설정)"),
            if git.is_empty() { "(없음)" } else { &git },
            if base.is_empty() { "(없음)" } else { &base },
        )
    } else if let Some(prefix) = prefix.as_deref() {
        if registered_cell.to_lowercase() == prefix.to_lowercase() {
            format!("repo {quoted} 이 이미 카테고리 {} 로 등록됨 (areas.md) — 변경 없음.", py_repr_str(&registered_cell))
        } else if !registered_cell.is_empty() {
            return Err(reject(format!(
                "[중단] repo {quoted} 행은 이미 카테고리 {} 다 — {} 로 바꾸려면 기발행 ID 까지 옮기는 `pm board prefix rename {registered_cell} {prefix}` 를 쓰라(init 은 카테고리를 갈아끼우지 않는다). {NOTHING_WRITTEN}.",
                py_repr_str(&registered_cell),
                py_repr_str(prefix)
            )));
        } else {
            if let Err(refused) = set_cell(edits, &ctx.home, repo_name, "prefix", prefix)? {
                return Err(EngineError::new(refused.type_name(), refused.to_string()).into());
            }
            format!("✓ areas.md 카테고리 등록: repo={repo_name} | prefix={prefix} (기존 행의 prefix 칼럼 갱신·행 추가 없음)")
        }
    } else {
        format!(
            "repo {quoted} 이미 등록됨 (areas.md) — 행 추가 없음 (카테고리 {}).",
            if registered_cell.is_empty() { "(빈 칼럼 · none)" } else { &registered_cell }
        )
    };
    Ok(message)
}

/// `wiki/pm_state.md` 가 없고 틀이 있으면 `{{DATE}}` 를 오늘(현지)로 바꿔 쓴다(줄 끝 `\n`).
fn seed_pm_state(ctx: &Ctx) -> Result<(), PmError> {
    let wiki = wiki_dir(&ctx.home);
    let target = wiki.join(PM_STATE_FILE);
    let template = wiki.join(PM_STATE_TEMPLATE_FILE);
    if exists(&target)? || !exists(&template)? {
        return Ok(());
    }
    let form = read_text(&template).map_err(EngineError::from)?.replace(DATE_TOKEN, &today_local(ctx.clock)?);
    write_atomic(&target, form.as_bytes()).map_err(EngineError::from)?;
    ctx.out.line(&format!("✓ pm_state.md 생성 ({} 에서)", rel_to_repo(&ctx.home, &template)));
    Ok(())
}

/// 완료 안내 — 이 클론에서 `pm board new` 가 실제로 낼 ID 꼴(등록 카테고리가 둘 이상이면 모호).
fn completion_guide(ctx: &Ctx, repo_name: &str) -> Result<(), PmError> {
    let issued = id_prefix(&ctx.home, None)?;
    let ambiguous = issued.is_none() && registered_prefixes(&ctx.home)?.len() >= AMBIGUOUS_CATEGORY_COUNT;
    let (mode, id_line) = if ambiguous {
        (
            format!("repo {repo_name} · 카테고리 모호(등록 카테고리 ≥2)"),
            "무명시 `pm board new` 발행 불가 — 등록 카테고리가 여럿이다. `pm board new --prefix <PFX> --user-ack <PFX>` 로 명시하거나 task prefix 를 지정하라(`pm config task prefix <task> <PFX>`).".to_string(),
        )
    } else {
        let idfmt = issued.as_deref().map_or_else(|| "T-NNNN (none 카테고리)".to_string(), |prefix| format!("T-{prefix}-NNN"));
        (
            format!("repo {repo_name} · 카테고리 {}", issued.as_deref().unwrap_or("none(무prefix)")),
            format!("`pm board new` 로 {idfmt} 발행"),
        )
    };
    let guide = INIT_GUIDE.replace("{mode}", &mode).replace("{id_line}", &id_line);
    for line in guide.split('\n') {
        ctx.out.line(line);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    //! Python `test_board_multipm.py`·`test_local_conf_identity_keys_retired.py`·`test_board_portability.py`·`test_local_conf_keys.py`
    //! (init 몫)·`test_idle_progress_watchdog.py`·`test_manifest_render_token_guard.py`·`test_areas_merge_union.py` 의 init 시험 옮김. 임시 홈
    //! (폴더 이름 `home`, board 폴더, 홈 뿌리 git)에서 실제 git 으로 돌려 등록부·local.conf·pm_state 와 출력을 본다. 시계는 2026-12-10 고정.
    use super::*;
    use crate::test_git::TestHome;
    use pm_infra::git::RealGit;

    const AREAS: &str = ".project_manager/board/areas.md";
    const AREAS_HEAD: &str = "| repo | prefix | git | verify | owner | base | protected | area_owner | ci | ask | release |\n|---|---|---|---|---|---|---|---|---|---|---|\n";
    const LOCAL_CONF: &str = ".project_manager/local.conf";
    const TEMPLATE: &str = "# pm_state\n갱신: {{DATE}}\n";

    fn args() -> InitArgs {
        InitArgs { prefix: None, user_ack: None, area: None, owner: None, user: None, repo: None, task: None }
    }

    fn prefixed(prefix: &str, area: Option<&str>) -> InitArgs {
        InitArgs { prefix: Some(prefix.into()), user_ack: Some(prefix.into()), area: area.map(str::to_string), ..args() }
    }

    /// 홈 뿌리 git(최상위, origin 없음)과 pm_state 틀.
    fn home() -> TestHome {
        let home = TestHome::new();
        home.write(".project_manager/wiki/pm_state.template.md", TEMPLATE);
        home.init_home_git();
        home
    }

    /// (종료 코드 또는 엔진 오류 줄·거절 글, 표준 출력, 표준 오류).
    fn init(home: &TestHome, args: &InitArgs) -> (String, String, String) {
        let real = RealGit::new(&home.env).unwrap();
        let code = match board_init(&home.ctx(&real), args, false) {
            Ok(exit) => exit.code().to_string(),
            Err(PmError::Engine(error)) => error.lines().join("\n"),
            Err(PmError::Reject(text)) => format!("거절: {text}"),
        };
        let (out, err) = home.take();
        (code, out, err)
    }

    fn rows(home: &TestHome) -> Vec<String> {
        home.read(AREAS).lines().filter(|line| line.starts_with("| ") && !line.starts_with("| repo ")).map(str::to_string).collect()
    }

    fn root(home: &TestHome) -> String {
        display(&home.home.root)
    }

    /// `test_cmd_init_without_prefix_registers_repo_row_with_empty_prefix`, `test_init_absent_writes_full_default`(바꿔 옮김: 다섯 줄, 235
    /// 바이트), `test_t0956_init_records_self_row_coordinates`(origin 없음), `test_cmd_init_area_owner_falls_back_to_git_email`,
    /// `test_cmd_init_owner_empty_when_session_unbound`, `test_t0962_init_owner_has_no_session_derivation`, `test_cmd_init_is_quiet_on_a_fresh_home`,
    /// `test_board_init_seeds_pm_state_with_creation_date`, `test_repo_only_init_registers_with_zero_active_leases`,
    /// `test_completion_surface_prints_only_id_formats_the_board_will_issue`(무접두 몫) — 첫 init 의 전체 출력과 쓴 파일.
    #[test]
    fn first_init_writes_row_conf_and_state() {
        let home = home();
        let (code, out, err) = init(&home, &args());
        let root = root(&home);
        // 출력의 서식 파일 경로는 OS 구분자로 찍힌다(Windows 는 역사선).
        let template = [".project_manager", "wiki", "pm_state.template.md"].join(std::path::MAIN_SEPARATOR_STR);
        assert_eq!(code, "0", "{out}{err}");
        assert_eq!(
            out,
            format!(
                "✓ areas.md 등록: repo=home | prefix=(빈 칼럼 · none 카테고리) | owner=(미상 — --owner·--task 미지정) | area_owner=t@t | git={root} | \
                 base=main (홈이 등록된 저장소 home 이라 커밋까지)\n✓ local.conf: ctx 비율 (세션·prefix 는 conf 키가 아니다 — 세션=슬롯 대여 기록 · prefix=areas.md)\n✓ pm_state.md 생성 \
                 ({template} 에서)\n✓ pre-push 훅 설치 — 자기 저장소의 .git/hooks (lint 통과 조건은 항상 · 회귀 통과 조건은 PM 홈이 담은 등록 저장소가 있을 \
                 때만)\n─ init 완료 — 이 clone setup 끝 (repo home · 카테고리 none(무prefix)) ─\n  3계층: \
                 엔진(upstream) / 공유상태(main: board·status·log·ADR) / per-clone 로컬(pm_state·local.conf · git-ignored)\n  규칙: 내구 진실은 공유 채널에만 · \
                 pm_state 는 버려도 되는 로컬 · 공유 파일 직접 난편집 금지\n  ID:   `pm board new` 로 T-NNNN (none 카테고리) 발행\n\n"
            )
        );
        assert_eq!(
            err,
            "  ⚠ 이 홈은 아직 작업 폴더가 없다 — 귀속 조작(claim·complete)이 세션 미해소로 중단된다. `pm config worktree add <repo> --user-ack <repo>` 로 먼저 만들어라.\n"
        );
        assert_eq!(rows(&home), [format!("| home |  | {root} |  |  | main |  | t@t |  |  |  |")]);
        let conf = home.read(LOCAL_CONF);
        assert_eq!(conf.len(), 235, "{conf}");
        assert!(conf.starts_with('#') && !conf.contains("runtime.py"), "{conf}");
        assert_eq!(home.read(".project_manager/wiki/pm_state.md"), "# pm_state\n갱신: 2026-12-10\n");
        // R7-06: PM 홈 pre-push 훅(서명 있는 짧은 훅 파일)을 자기 `.git/hooks` 에 쓴다.
        assert!(home.read(".git/hooks/pre-push").contains("# pm pre-push gate (pm 이 쓴 파일. 고치지 말 것)\nexec '"));
    }

    /// `test_cmd_init_without_prefix_is_idempotent`, `test_repeated_init_is_byte_identical`, `test_init_rerun_preserves_custom_operational_keys`,
    /// `test_init_without_prefix_leaves_no_unregistered_shape`, `test_cmd_init_prints_the_unknown_key_line_for_a_pre_existing_conf`(바꿔 옮김:
    /// `runtime.py` 도 모르는 키) — 다시 init 은 행을 더하지 않고 local.conf 바이트를 지키며, 있던 local.conf 의 모르는 키를 알린다.
    #[test]
    fn rerun_is_idempotent_and_keeps_conf() {
        let home = home();
        init(&home, &args());
        let (areas, conf) = (home.read(AREAS), home.read(LOCAL_CONF));
        let (code, out, _) = init(&home, &args());
        assert_eq!(code, "0");
        assert!(out.starts_with("repo 'home' 이미 등록됨 (areas.md) — 행 추가 없음 (카테고리 (빈 칼럼 · none)).\n"), "{out}");
        assert_eq!((home.read(AREAS), home.read(LOCAL_CONF)), (areas, conf));
        home.write(LOCAL_CONF, "# 사용자 주석\nctx.checkpoint_at_pct=50\nunknown.key=1\nruntime.py=python3\n");
        let (code, out, _) = init(&home, &args());
        assert_eq!(code, "0");
        assert!(out.contains("\n  ⚠ 엔진이 모르는 local.conf 키: `unknown.key`, `runtime.py` (오타 또는 폐기 키"), "{out}");
        let kept = home.read(LOCAL_CONF);
        assert!(kept.starts_with("# 사용자 주석\nctx.checkpoint_at_pct=50\nunknown.key=1\nruntime.py=python3\n"), "{kept}");
    }

    /// `test_cmd_init_prefixed_registers_row_and_writes_no_identity_keys`, `test_cmd_init_new_prefix_without_area_rejected`,
    /// `test_cmd_init_prefixed_rerun_no_duplicate_areas`, `test_cmd_init_accepts_uppercase_prefix`, `test_init_prefixed_label_names_repo_and_category`,
    /// `test_completion_surface_prints_only_id_formats_the_board_will_issue`(접두 몫), `test_category_named_after_the_clone_folder_stays_one_row`,
    /// `test_category_init_after_bare_init_updates_the_cell_not_a_second_row` — 새 접두 등록과 다시 init.
    #[test]
    fn prefixed_init_registers_once() {
        let home = home();
        let (code, _, _) = init(&home, &InitArgs { area: None, ..prefixed("acct", None) });
        assert_eq!(code, "거절: 새 prefix 'acct' 등록엔 --area <설명> 필요.");
        assert!(!home.path(AREAS).exists() && !home.path(LOCAL_CONF).exists());
        let (code, out, _) = init(&home, &prefixed("acct", Some("회계")));
        assert_eq!(code, "0", "{out}");
        assert!(out.starts_with("[승인 감사]"), "{out}");
        assert!(out.contains("✓ areas.md 등록: repo=home | prefix=acct | "), "{out}");
        assert!(out.contains("(repo home · 카테고리 acct) ─\n") && out.contains("  ID:   `pm board new` 로 T-acct-NNN 발행\n"), "{out}");
        let conf = home.read(LOCAL_CONF);
        assert!(!conf.contains("identity.") && !conf.contains("prefix"), "{conf}");
        let (code, out, _) = init(&home, &InitArgs { prefix: Some("ACCT".into()), ..args() });
        assert_eq!(code, "0");
        assert!(out.starts_with("repo 'home' 이 이미 카테고리 'acct' 로 등록됨 (areas.md) — 변경 없음.\n"), "{out}");
        assert_eq!(rows(&home).len(), 1);
        let other = self::home();
        init(&other, &args());
        let (code, out, _) = init(&other, &prefixed("home", Some("본체")));
        assert_eq!(code, "0");
        assert!(out.contains("✓ areas.md 카테고리 등록: repo=home | prefix=home (기존 행의 prefix 칼럼 갱신·행 추가 없음) (홈이 등록된 저장소 home 이라 커밋까지)\n"), "{out}");
        assert_eq!(rows(&other).len(), 1);
        assert_eq!(id_prefix(&other.home, None).unwrap().as_deref(), Some("home"));
        let out_sink = &other.out;
        assert_eq!(pm_infra::ticket_store::next_id(&other.home, out_sink, Some("home")).unwrap(), "T-home-001");
    }

    /// `test_cmd_init_fold_reuses_registered_canonical_prefix`, `test_cmd_init_fold_reuses_ticket_prefix_canonical_case`,
    /// `test_both_id_formats_keep_resolving_on_a_mixed_board` — 대소문자만 다른 접두는 이미 있는 정본 표기로 쓰고, 두 ID 꼴이 함께 풀린다.
    #[test]
    fn fold_reuses_the_canonical_case() {
        let home = home();
        home.write(".project_manager/board/tickets/open/T-Pay-001-seed.md", "---\nid: T-Pay-001\ntitle: seed\nstatus: open\ncreated: '2026-08-21'\n---\n# T-Pay-001 — seed\n");
        let (code, out, _) = init(&home, &InitArgs { prefix: Some("pay".into()), area: Some("결제".into()), ..args() });
        assert_eq!(code, "0", "{out}");
        assert!(out.contains("| prefix=Pay |"), "{out}");
        let (code, out, _) = init(&home, &InitArgs { prefix: Some("PAY".into()), ..args() });
        assert_eq!(code, "0");
        assert!(out.starts_with("repo 'home' 이 이미 카테고리 'Pay' 로 등록됨 (areas.md) — 변경 없음.\n"), "{out}");
        home.write(".project_manager/board/tickets/open/T-0779-seed.md", "---\nid: T-0779\ntitle: seed\nstatus: open\ncreated: '2026-08-21'\n---\n# T-0779 — seed\n");
        assert_eq!(pm_infra::ticket_store::next_id(&home.home, &home.out, None).unwrap(), "T-0780");
        assert_eq!(pm_infra::ticket_store::next_id(&home.home, &home.out, Some("Pay")).unwrap(), "T-Pay-002");
    }

    /// `test_cmd_init_rejects_reserved_prefix_none`, `test_changing_the_category_by_init_is_refused_with_zero_side_effects`,
    /// `test_a_category_taken_by_another_repo_is_refused`, `test_prefix_in_other_folder_clone_without_own_row_stops` — 거절은 쓰기 0.
    #[test]
    fn prefix_refusals_write_nothing() {
        let home = home();
        let (code, _, _) = init(&home, &prefixed("none", Some("x")));
        assert!(code.starts_with("거절: [중단] "), "{code}");
        init(&home, &prefixed("acct", Some("회계")));
        home.write(AREAS, &format!("{}| other | ops |  |  | me |  |  |  |\n", home.read(AREAS)));
        let (areas, conf) = (home.read(AREAS), home.read(LOCAL_CONF));
        let (code, _, _) = init(&home, &prefixed("bill", Some("x")));
        assert!(code.starts_with("거절: [중단] repo 'home' 행은 이미 카테고리 'acct' 다 — 'bill' 로 바꾸려면 기발행 ID 까지 옮기는 `pm board prefix rename acct bill`"), "{code}");
        let (code, _, _) = init(&home, &InitArgs { prefix: Some("OPS".into()), ..args() });
        assert!(code.starts_with("거절: [중단] 카테고리 'ops' 는 이미 repo 'other' 행에 등록돼 있다"), "{code}");
        assert_eq!((home.read(AREAS), home.read(LOCAL_CONF)), (areas, conf));
        let other = self::home();
        other.write(AREAS, &format!("{AREAS_HEAD}| zz |  |  |  |  |  |  |  |\n"));
        let (code, _, _) = init(&other, &prefixed("qc", Some("x")));
        assert_eq!(code, "거절: [중단] areas.md 에 이 폴더 이름(home)의 행이 없다. 카테고리를 줄 행을 --repo <행 이름> 으로 지정하라(등록된 repo 행: zz). 등록·conf 어떤 것도 쓰지 않았다.");
        assert!(!other.path(LOCAL_CONF).exists());
    }

    /// `test_init_in_multi_repo_home_without_own_row_writes_nothing_and_says_so`, `test_explicit_repo_flag_names_the_areas_row_not_the_prefix`,
    /// `test_cmd_init_repo_name_override_registers_that_name`, `test_t0956_init_other_repo_name_leaves_coordinates_empty`,
    /// `test_cmd_init_area_owner_from_explicit_user` — 다른 행만 있는 홈의 알림, `--repo` 행 등록(좌표 빈 칸), `--user`·`--owner`.
    #[test]
    fn other_rows_and_explicit_repo() {
        let home = home();
        home.write(AREAS, &format!("{AREAS_HEAD}| svc |  | https://example.invalid/svc.git |  | me |  |  |  |\n| web |  | https://example.invalid/web.git |  | me |  |  |  |\n"));
        let before = home.read(AREAS);
        let (code, out, _) = init(&home, &args());
        assert_eq!(code, "0");
        assert!(out.starts_with(
            "repo 'home' 행이 areas.md 에 없고 이 홈과 같은 저장소(git 주소)를 가리키는 행도 없다. 행을 더하지 않았다(등록된 repo 행: svc, web). 이 홈을 \
             저장소로 등록하려면 pm config init --repo <이름> 을 실행한다.\n"
        ), "{out}");
        assert_eq!(home.read(AREAS), before);
        assert!(home.path(LOCAL_CONF).is_file());
        let root = root(&home);
        home.write(AREAS, &format!("{before}| self |  | {root} |  | me |  |  |  |\n"));
        let (_, out, _) = init(&home, &args());
        assert!(out.starts_with("repo 'home' 행이 areas.md 에 없다. 이 홈과 같은 저장소(git 주소)를 가리키는 행: self. 행을 더하지 않았다.\n"), "{out}");
        let (code, out, _) = init(&home, &InitArgs { repo: Some("other".into()), owner: Some("나".into()), user: Some("사용자".into()), ..args() });
        assert_eq!(code, "0");
        assert!(out.starts_with("✓ areas.md 등록: repo=other | prefix=(빈 칼럼 · none 카테고리) | owner=나 | area_owner=사용자 | git=(없음) | base=(없음) (홈이 등록된 저장소 self 이라 커밋까지)\n"), "{out}");
        assert!(rows(&home).contains(&"| other |  |  |  | 나 |  |  | 사용자 |  |  |  |".to_string()), "{:?}", rows(&home));
        let (code, out, _) = init(&home, &InitArgs { repo: Some("third".into()), prefix: Some("th".into()), user_ack: Some("th".into()), area: Some("셋".into()), ..args() });
        assert_eq!(code, "0");
        assert!(out.contains("✓ areas.md 등록: repo=third | prefix=th | "), "{out}");
    }

    /// `test_cmd_init_area_owner_falls_back_to_local_conf`, `test_cmd_init_area_owner_graceful_when_user_unknown` — local.conf
    /// `identity.user` 가 git 이메일보다 앞서고, 둘 다 없으면 빈 칸과 미상 표기.
    #[test]
    fn area_owner_resolution() {
        let home = home();
        home.write(LOCAL_CONF, "identity.user=conf-user\n");
        let (_, out, _) = init(&home, &args());
        assert!(out.contains("| area_owner=conf-user |"), "{out}");
        // git 설정에 이메일이 없어도 커밋은 만들 수 있는 PC(작성자를 환경 변수로 받는다).
        let mut other = self::home();
        std::fs::write(other.root.join("user-home").join(".gitconfig"), "").unwrap();
        other.env = pm_infra::env::Env::from_pairs(
            other
                .env
                .iter()
                .map(|(name, value)| (name.to_os_string(), value.to_os_string()))
                .chain(["GIT_AUTHOR_NAME", "GIT_AUTHOR_EMAIL", "GIT_COMMITTER_NAME", "GIT_COMMITTER_EMAIL"].map(|name| (name.into(), "t@t".into()))),
        );
        let (code, out, _) = init(&other, &args());
        assert_eq!(code, "0");
        assert!(out.contains("| area_owner=(미상 — local.conf identity.user= / git user.email 미설정) |"), "{out}");
        assert!(rows(&other)[0].ends_with("| main |  |  |  |  |  |"), "{:?}", rows(&other));
    }

    /// `test_t0956_init_records_self_row_coordinates`(4펼침, 바꿔 옮김) — origin 있음은 주소와 base, 자격증명 든 주소는 빈 좌표와
    /// 사유를 뺀 안내(D6), 분리 HEAD 와 최상위 아님은 거절(D5, 행 없음).
    #[test]
    fn self_row_coordinates() {
        let home = home();
        home.git(&home.home.root, &["remote", "add", "origin", "git@example.invalid:me/home.git"]);
        let (_, out, err) = init(&home, &args());
        assert!(out.contains("| git=git@example.invalid:me/home.git | base=main (홈이 등록된 저장소 home 이라 커밋까지)\n"), "{out}");
        assert!(!err.contains("자기 행의 git·base"), "{err}");
        let detached = self::home();
        detached.git(&detached.home.root, &["checkout", "-q", "--detach"]);
        let (code, _, _) = init(&detached, &args());
        assert!(code.starts_with("거절: 멈춤: PM 홈 저장소가 브랜치에서 떨어져 있다."), "{code}");
        assert!(!detached.path(AREAS).exists() && !detached.path(LOCAL_CONF).exists());
        let credentials = self::home();
        credentials.git(&credentials.home.root, &["remote", "add", "origin", "https://u:p@example.invalid/x.git"]);
        let bare = display(&credentials.root.join("home-remote.git"));
        credentials.git(&credentials.root, &["init", "-q", "--bare", &bare]);
        credentials.git(&credentials.home.root, &["remote", "add", "backup", &bare]);
        credentials.git(&credentials.home.root, &["push", "-q", "-u", "backup", "main"]);
        let (code, out, err) = init(&credentials, &args());
        assert_eq!(code, "0");
        assert!(out.contains("| git=(없음) | base=(없음)"), "{out}");
        assert!(err.starts_with(&format!("{SELF_COORDINATES_UNKNOWN}\n")), "{err}");
        assert!(!err.contains("최상위"), "{err}");
        let nested = TestHome::new();
        std::fs::remove_dir_all(nested.home.root.join(".git")).unwrap();
        nested.write(".project_manager/wiki/pm_state.template.md", TEMPLATE);
        nested.git(&nested.root, &["init", "-q"]);
        nested.git(&nested.root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        let (code, _, _) = init(&nested, &args());
        assert!(code.starts_with("거절: [중단] PM 홈이 자기 git 저장소의 최상위가 아닙니다") || code.starts_with("거절: [중단] "), "{code}");
        assert!(!nested.path(AREAS).exists() && !nested.path(LOCAL_CONF).exists());
    }

    /// Python `test_s4b_board_storage.py::test_self_row_keeps_partly_filled_row` — git 칸이 이미 채워진 자기 행은 다시 init 해도 그대로다
    /// (origin 이 있어도 좌표로 덮지 않는다). `test_self_row_duplicate_is_loud` — 자기 행이 둘이면 init 은 실패로 멈추고 아무것도 쓰지 않는다.
    #[test]
    fn self_row_kept_when_filled_and_duplicate_is_loud() {
        let home = home();
        let bare = display(&home.root.join("home-remote.git"));
        home.git(&home.root, &["init", "-q", "--bare", &bare]);
        home.git(&home.home.root, &["remote", "add", "origin", &bare]);
        home.git(&home.home.root, &["push", "-q", "-u", "origin", "main"]);
        home.write(AREAS, &format!("{AREAS_HEAD}| home |  | supplied |  |  |  |  |  |\n"));
        let before = home.read(AREAS);
        let (code, _, _) = init(&home, &args());
        assert_eq!(code, "0");
        assert_eq!(home.read(AREAS), before);

        let twice = self::home();
        twice.write(AREAS, &format!("{AREAS_HEAD}| home | x |  |  |  |  |  |  |\n| home | y |  |  |  |  |  |  |\n"));
        let before = twice.read(AREAS);
        let (code, _, _) = init(&twice, &prefixed("acct", Some("회계")));
        assert!(code.starts_with("거절: [중단] areas.md 에 repo 'home' 행이 2개다(중복)"), "{code}");
        assert_eq!(twice.read(AREAS), before);
        assert!(!twice.path(LOCAL_CONF).exists(), "실패한 init 이 local.conf 를 썼다");
    }

    /// `test_completion_surface_flags_ambiguity_instead_of_a_bare_id_it_cannot_issue` — 등록 카테고리가 둘이면 완료 안내가 무접두 ID 를
    /// 내지 않고 `--prefix <PFX>` 를 가리킨다.
    #[test]
    fn completion_guide_flags_ambiguity() {
        let home = home();
        init(&home, &args());
        home.write(AREAS, &format!("{}| other | ops |  |  | other_1 |  |  |  |\n", home.read(AREAS)));
        let (code, out, _) = init(&home, &prefixed("acct", Some("회계")));
        assert_eq!(code, "0", "{out}");
        assert!(out.contains("(repo home · 카테고리 모호(등록 카테고리 ≥2)) ─\n"), "{out}");
        assert!(out.contains("--prefix <PFX>") && !out.contains("T-NNNN (none 카테고리)") && !out.contains("세션이 바인딩") && !out.contains("세션 미바인딩"), "{out}");
    }

    /// 설계 D7 — local.conf 를 읽지 못하는 홈(UTF-8 아님)은 등록부(칸 고치기 갈래 포함)를 바꾸기 전에 엔진 오류로 멈춘다(부분 init 없음).
    #[test]
    fn unreadable_conf_stops_before_the_registry_write() {
        let home = home();
        init(&home, &args());
        let areas = home.read(AREAS);
        std::fs::write(home.path(LOCAL_CONF), b"identity.user=\xff\n").unwrap();
        let (code, out, _) = init(&home, &prefixed("acct", Some("회계")));
        assert!(code.starts_with("[엔진 오류] UTF-8 오류"), "{code}");
        assert!(out.starts_with("[승인 감사]") && !out.contains("✓"), "{out}");
        assert_eq!(home.read(AREAS), areas);
        assert_eq!(std::fs::read(home.path(LOCAL_CONF)).unwrap(), b"identity.user=\xff\n");
    }

    /// `_init_repo_name` — 표를 깨는 이름은 거절(쓰기 0), canonical 이 아닌 이름은 경고 한 줄 뒤 그대로 등록. `--task` 는 이름을 검사한다.
    #[test]
    fn repo_name_and_task_checks() {
        let home = home();
        let (code, _, _) = init(&home, &InitArgs { repo: Some("a|b".into()), ..args() });
        assert_eq!(code, "거절: [중단] areas.md 에 등록할 repo 이름을 유도할 수 없다 (후보 'a|b') — `--repo <repo>` 으로 명시하라 (등록·conf 어떤 것도 쓰지 않았다).");
        let (code, _, _) = init(&home, &InitArgs { task: Some("../x".into()), ..args() });
        assert!(code.starts_with("거절: [중단] "), "{code}");
        assert!(!home.path(AREAS).exists() && !home.path(LOCAL_CONF).exists());
        let (code, out, _) = init(&home, &InitArgs { repo: Some("I.dot".into()), ..args() });
        assert_eq!(code, "0");
        assert!(out.starts_with("  ⚠ 등록 repo 이름 'I.dot' 이 canonical 형식"), "{out}");
    }
}
