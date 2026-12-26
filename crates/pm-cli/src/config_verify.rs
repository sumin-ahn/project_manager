//! `pm config verify <대상> [<값>]` — 검증 방법 보기·정하기 (Python `cli/config_verify.py`).
//!
//! 대상은 저장소(`<repo>`, areas.md 의 `verify` 칸) 또는 슬롯(`work/<repo>_<N>`, 대여 행 `verify`)이다. 값을 생략하면 보기, 주면
//! 쓰기다. 쓰기는 `verify_rules::parse` 를 통과한 값의 `render` 만 저장하고, 틀리면 아무 파일도 바꾸지 않는다. 저장소 값 쓰기만
//! board 동기를 부른다(경로는 등록부 하나).

use crate::record::record;
use crate::config_cli::FACADE_PROG;
use crate::config_cmd::{refuse, unhandled};
use pm_core::areas_rules::{row_get, AreasCellError};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::identity_args::normalize_slot_value;
use pm_core::verify_rules::{parse, render, set_commands, Layer, Resolved, VerifyValue};
use pm_core::ask_rules::parse_ask;
use pm_infra::areas_store::{repo_ask, repo_ci, repo_release, repo_verify, set_cell};
use pm_infra::record_push::{Place, Planned};
use pm_infra::ctx::Ctx;
use pm_infra::pool_store::{list_leases, read_lease};
use pm_infra::stores::areas_rows;
use pm_infra::verification::{effective_for, resolve};
use pm_infra::worktree_pool::{set_verify, SlotOpError, SlotRefusal};
use pm_pycompat::pyfmt::{py_repr_str, py_strip};

/// 슬롯 값을 지워 저장소 값을 물려받게 하는 값(슬롯 대상에서만).
const INHERIT: &str = "inherit";
pub(crate) const UNSET_LABEL: &str = "(정하지 않음)";
/// 명령이 없다는 표시와, 그렇게 두는 값.
const NO_COMMAND: &str = "없음";
const COMMAND_NONE: &str = "none";

/// 저장소에만 적는 명령. 칸과 옵션의 이름, 보이는 이름이다.
pub(crate) struct RepoCommand {
    column: &'static str,
    label: &'static str,
}

pub(crate) const CI: RepoCommand = RepoCommand { column: "ci", label: "CI" };
pub(crate) const RELEASE: RepoCommand = RepoCommand { column: "release", label: "릴리즈" };
const ASK_COLUMN: &str = "ask";
const INHERITED_LABEL: &str = "(물려받음)";
/// 대상 글에 이 글자가 있으면 슬롯이다.
const SLOT_TARGET_SEPARATORS: [char; 2] = ['/', '\\'];

/// `describe(resolved)` — 적용 값과 출처 한 줄. 정하지 않음이면 `(정하지 않음)`.
pub(crate) fn describe(resolved: &Resolved) -> String {
    match (&resolved.value, resolved.source) {
        (Some(value), Some(source)) => format!("{} (출처: {})", render(value), source_label(source)),
        _ => UNSET_LABEL.to_string(),
    }
}

fn source_label(layer: Layer) -> &'static str {
    match layer {
        Layer::Slot => "슬롯",
        Layer::Repo => "저장소",
    }
}

fn repo_missing(ctx: &Ctx, repo: &str) -> Exit {
    refuse(
        ctx,
        &format!(
            "areas.md 에 repo {} 행이 없다 — 검증 값은 등록된 저장소에만 정한다. 먼저 `{FACADE_PROG} repo add {repo} --git <url>` 로 \
             등록하라. 슬롯이면 work/{repo} 처럼 work/ 를 붙여 적는다.",
            py_repr_str(repo)
        ),
    )
}

fn slot_missing(ctx: &Ctx, slot: &str) -> Exit {
    refuse(ctx, &format!("슬롯 {} 의 대여 기록이 없다 — `{FACADE_PROG} status` 로 슬롯 이름을 본다.", py_repr_str(slot)))
}

fn empty_value(ctx: &Ctx) -> Exit {
    refuse(
        ctx,
        "빈 값은 쓸 수 없다 — `none` 또는 `command: <명령>` 을 적는다. 저장소 값을 정하지 않음으로 되돌리는 형식은 없다(잘못 정한 \
         값은 다른 값을 적어 바꾼다).",
    )
}

fn repo_row_count(ctx: &Ctx, repo: &str) -> Result<usize, EngineError> {
    Ok(areas_rows(&ctx.home)?.iter().filter(|row| row_get(row, "repo") == Some(repo)).count())
}

fn show_repo(ctx: &Ctx, repo: &str) -> Result<Exit, PmError> {
    if repo_row_count(ctx, repo)? == 0 {
        return Ok(repo_missing(ctx, repo));
    }
    let repo_text = repo_verify(&ctx.home, repo)?;
    let repo_value = match parse(repo_text.as_deref(), Layer::Repo) {
        Ok(value) => value,
        Err(error) => return Ok(refuse(ctx, &error.with_target(repo).to_string())),
    };
    let shown = match (&repo_value, &repo_text) {
        (Some(_), Some(text)) => text.as_str(),
        _ => UNSET_LABEL,
    };
    ctx.out.line(&format!("저장소 {repo} 검증 값: {shown}"));
    for lease in list_leases(&ctx.home)?.iter().filter(|lease| lease.repo == repo) {
        match effective_for(lease, repo_text.as_deref()) {
            Ok(resolved) => ctx.out.line(&format!("  {}: {}", lease.slot, describe(&resolved))),
            Err(error) => return Ok(refuse(ctx, &error.to_string())),
        }
    }
    if repo_value.is_none() {
        ctx.out.line(&format!("정하는 명령: {}", set_commands(repo)));
    }
    for (command, text) in [(CI, repo_ci(&ctx.home, repo)?), (RELEASE, repo_release(&ctx.home, repo)?)] {
        ctx.out.line(&format!("{}: {}", command.label, text.as_deref().unwrap_or(NO_COMMAND)));
    }
    ctx.out.line(&format!("확인할 명령: {}", repo_ask(&ctx.home, repo)?.as_deref().unwrap_or(UNSET_LABEL)));
    Ok(Exit::Success)
}

fn show_slot(ctx: &Ctx, slot: &str) -> Result<Exit, PmError> {
    let Some(lease) = read_lease(&ctx.home, slot)? else { return Ok(slot_missing(ctx, slot)) };
    let resolved = match resolve(ctx, &lease.repo, Some(slot)) {
        Ok(resolved) => resolved,
        Err(SlotOpError::Refused(SlotRefusal::VerifyNotation(error))) => return Ok(refuse(ctx, &error.to_string())),
        Err(error) => return Err(unhandled(error)),
    };
    let repo_text = repo_verify(&ctx.home, &lease.repo)?;
    ctx.out.line(&format!("슬롯 {slot} (repo={})", lease.repo));
    ctx.out.line(&format!("  슬롯 값: {}", lease.verify.as_deref().filter(|v| !v.is_empty()).unwrap_or(INHERITED_LABEL)));
    ctx.out.line(&format!("  저장소 값: {}", repo_text.as_deref().unwrap_or(UNSET_LABEL)));
    ctx.out.line(&format!("  적용 값: {}", describe(&resolved)));
    if resolved.value.is_none() {
        ctx.out.line(&format!("정하는 명령: {} (저장소 값: {})", set_commands(slot), set_commands(&lease.repo)));
    }
    Ok(Exit::Success)
}

fn write_repo(ctx: &Ctx, repo: &str, value: &str) -> Result<Exit, PmError> {
    let stripped = py_strip(value);
    if stripped.is_empty() {
        return Ok(empty_value(ctx));
    }
    if stripped == INHERIT {
        return Ok(refuse(
            ctx,
            &format!("저장소 값에는 `{INHERIT}` 를 쓸 수 없다(물려받기는 슬롯 값에만 있다). {} 로 정한다.", set_commands(repo)),
        ));
    }
    let parsed = match parse(Some(value), Layer::Repo) {
        Ok(Some(parsed)) => parsed,
        Ok(None) => unreachable!("빈 값은 위에서 거절했다"),
        Err(error) => return Ok(refuse(ctx, &error.to_string())),
    };
    let new_text = render(&parsed);
    write_cell(ctx, repo, "verify", &new_text, &|old| format!("✓ areas.md verify 갱신: {repo}  {} → {new_text}", if old.is_empty() { UNSET_LABEL } else { old }))
}

/// `pm config verify <저장소> --ci '<명령>'` 과 `--release '<명령>'`. `none` 이면 지운다.
pub(crate) fn write_command(ctx: &Ctx, target: &str, kind: &RepoCommand, command: &str) -> Result<Exit, PmError> {
    let command = py_strip(command);
    if target.contains(SLOT_TARGET_SEPARATORS) {
        return Ok(refuse(ctx, &format!("{} 명령은 저장소에만 적는다. 슬롯에는 적지 않는다", kind.label)));
    }
    if command.is_empty() {
        return Ok(refuse(ctx, &format!("빈 값은 쓸 수 없다. {} 명령을 지우려면 `{FACADE_PROG} verify {target} --{} {COMMAND_NONE}`", kind.label, kind.column)));
    }
    let value = if command == COMMAND_NONE { "" } else { command };
    let shown = |value: &str| if value.is_empty() { NO_COMMAND.to_string() } else { value.to_string() };
    write_cell(ctx, target, kind.column, value, &|old| format!("✓ areas.md {} 갱신: {target}  {} → {}", kind.column, shown(old), shown(value)))
}

/// `pm config verify <저장소> --ask '<값>'` — 사용자의 확인이 필요한 명령과 파일. `none` 은 없다고 정한 것이다.
pub(crate) fn write_ask(ctx: &Ctx, target: &str, asked: &str) -> Result<Exit, PmError> {
    let asked = py_strip(asked);
    if target.contains(SLOT_TARGET_SEPARATORS) {
        return Ok(refuse(ctx, "확인할 명령은 저장소에만 적는다. 슬롯에는 적지 않는다"));
    }
    if asked.is_empty() {
        return Ok(refuse(ctx, &format!("빈 값은 쓸 수 없다. 확인할 것이 없으면 `{FACADE_PROG} verify {target} --ask {COMMAND_NONE}`")));
    }
    if let Err(problem) = parse_ask(asked) {
        return Ok(refuse(ctx, &format!("{problem}. 예: `{FACADE_PROG} verify {target} --ask 'gh release delete; file:deploy/prod.yml'`")));
    }
    write_cell(ctx, target, ASK_COLUMN, asked, &|old| format!("✓ areas.md {ASK_COLUMN} 갱신: {target}  {} → {asked}", if old.is_empty() { UNSET_LABEL } else { old }))
}

/// 저장소 행의 칸 하나를 바꿔 올린다. `done` 은 옛 값으로 만드는 마친 글이다.
fn write_cell(ctx: &Ctx, repo: &str, column: &str, value: &str, done: &dyn Fn(&str) -> String) -> Result<Exit, PmError> {
    record(ctx, Place::Board, &mut |ctx, edits| {
        let old_text = match set_cell(edits, &ctx.home, repo, column, value)? {
            Ok((old, _new)) => old,
            Err(refused @ (AreasCellError::BadValue(_) | AreasCellError::HeaderNotCanonical)) => return Ok(Planned::Stop(refuse(ctx, &refused.to_string()))),
            Err(AreasCellError::RepoNotFound { .. }) => return Ok(Planned::Stop(repo_missing(ctx, repo))),
            Err(AreasCellError::DuplicateRepo { count, .. }) => {
                return Ok(Planned::Stop(refuse(
                    ctx,
                    &format!(
                        "areas.md 에 repo {} 행이 {count}개 있다(중복) — 어느 행을 고쳐야 하는지 기계가 정할 수 없다(리졸버는 first-match). \
                         areas.md 는 바꾸지 않았다. 한 행만 남기고 수동 정리한 뒤 다시 실행하라(`pm board lint` 의 `areas-duplicate-repo` \
                         권고가 같은 상태를 알린다).",
                        py_repr_str(repo)
                    ),
                )))
            }
            Err(other) => return Err(EngineError::new(other.type_name(), other.to_string()).into()),
        };
        Ok(Planned::Go { message: column.to_string(), done: done(&old_text) })
    })
}

fn write_slot(ctx: &Ctx, slot: &str, value: &str) -> Result<Exit, PmError> {
    let stripped = py_strip(value);
    if stripped.is_empty() {
        return Ok(empty_value(ctx));
    }
    let Some(lease) = read_lease(&ctx.home, slot)? else { return Ok(slot_missing(ctx, slot)) };
    let parsed: Option<VerifyValue> = if stripped == INHERIT {
        None
    } else {
        match parse(Some(value), Layer::Slot) {
            Ok(parsed) => parsed,
            Err(error) => return Ok(refuse(ctx, &error.to_string())),
        }
    };
    let updated = match set_verify(ctx, slot, parsed.as_ref()) {
        Ok(updated) => updated,
        Err(SlotOpError::Refused(SlotRefusal::NoLease(_))) => return Ok(slot_missing(ctx, slot)),
        Err(error) => return Err(unhandled(error)),
    };
    match parsed {
        None => ctx.out.line(&format!("✓ 슬롯 {slot} verify 지움 (저장소 값을 물려받는다)")),
        Some(_) => ctx.out.line(&format!(
            "✓ 슬롯 {slot} verify 갱신: {} → {}",
            lease.verify.as_deref().filter(|v| !v.is_empty()).unwrap_or(INHERITED_LABEL),
            updated.verify.as_deref().unwrap_or("None")
        )),
    }
    Ok(Exit::Success)
}

/// `cmd_verify` — 값 생략은 보기, 값이 있으면 쓰기(빈 글도 쓰기로 보고 거절).
pub(crate) fn verify(ctx: &Ctx, target: &str, value: Option<&str>) -> Result<Exit, PmError> {
    if target.contains(SLOT_TARGET_SEPARATORS) {
        let slot = normalize_slot_value(target);
        return match value {
            None => show_slot(ctx, &slot),
            Some(value) => write_slot(ctx, &slot, value),
        };
    }
    if !pm_core::areas_rules::validate_repo_name(target) {
        return Ok(refuse(
            ctx,
            &format!(
                "repo 이름 {} 형식 위반 — 허용: 영숫자로 시작, 이후 영숫자/`_`/`-` (정규식 `^[A-Za-z0-9][A-Za-z0-9_-]*$`). 슬롯은 \
                 `work/<repo>_<N>` 으로 적는다.",
                py_repr_str(target)
            ),
        ));
    }
    match value {
        None => show_repo(ctx, target),
        Some(value) => write_repo(ctx, target, value),
    }
}

#[cfg(test)]
mod tests {
    //! Python `test_pm_config_verify.py` 15개(36펼침, 인자 수 두 사례는 `config_cli::tests`)를 임시 홈의 실제 areas.md·대여 기록
    //! 위에서 돌린다. board 동기는 board 폴더를 실제 git 저장소로 두고 기록 실행기로 `commit` 호출을 센다.
    use super::*;
    use crate::test_git::{RecordingGit, TestHome};
    use pm_core::worktree_records::Lease;
    use pm_infra::git::RealGit;
    use pm_infra::paths::leases_file;
    use pm_infra::pool_store::{with_lease_lock, write_leases};

    const AREAS: &str = ".project_manager/board/areas.md";
    const LEASES: &str = ".project_manager/.local/worktree-leases.json";
    const AREAS_TEXT: &str = "# Area Registry\r\n\r\n> 설명 글은 그대로 남는다.\r\n\r\n\
        | repo | prefix | git | verify | owner | base | protected | area_owner | ci | ask | release |\r\n|---|---|---|---|---|---|---|---|---|---|---|\r\n\
        | app |  | git@h:me/app.git |  | me | main |  | me |\r\n| web |  | git@h:me/web.git |  | me | main | main | me |\r\n\r\n끝 글.\r\n";

    fn lease(slot: &str, repo: &str, verify: Option<&str>) -> Lease {
        Lease {
            slot: slot.into(),
            repo: repo.into(),
            session: String::new(),
            started: "t".into(),
            state: "idle".into(),
            git: None,
            role: "work".into(),
            bound: false,
            verify: verify.map(str::to_string),
            editing: Vec::new(),
            waiting: Vec::new(),
            extra: Vec::new(),
        }
    }

    struct Fixture {
        home: TestHome,
    }

    impl Fixture {
        fn new() -> Fixture {
            let home = TestHome::new();
            std::fs::write(home.path(AREAS), AREAS_TEXT).unwrap();
            let leases = [lease("work/app_1", "app", None), lease("work/app_2", "app", Some("command: make two")), lease("work/web_1", "web", None)];
            with_lease_lock(&home.home, || Ok(write_leases(&home.home, &leases)?)).unwrap();
            home.init_board_git();
            Fixture { home }
        }

        /// (종료 코드, 표준 출력, 표준 오류, board 커밋 수).
        fn run(&self, target: &str, value: Option<&str>) -> (u8, String, String, usize) {
            let real = RealGit::new(&self.home.env).unwrap();
            let git = RecordingGit::new(&real);
            let code = match verify(&self.home.ctx(&git), target, value) {
                Ok(exit) => exit.code(),
                Err(error) => panic!("엔진 오류: {error:?}"),
            };
            let commits = git.argvs().iter().filter(|argv| argv.iter().any(|arg| arg == "commit-tree")).count();
            let (out, err) = self.home.take();
            (code, out, err, commits)
        }

        fn snapshot(&self) -> (String, String) {
            (self.home.read(AREAS), self.home.read(LEASES))
        }

        fn rows(&self) -> Vec<pm_pycompat::pyjson::JValue> {
            match pm_pycompat::pyjson::loads(&self.home.read(LEASES)).unwrap().get("leases") {
                Some(pm_pycompat::pyjson::JValue::Arr(rows)) => rows.clone(),
                other => panic!("{other:?}"),
            }
        }

        fn slot_verify(&self, slot: &str) -> Option<String> {
            let rows = self.rows();
            let row = rows.iter().find(|row| matches!(row.get("slot"), Some(pm_pycompat::pyjson::JValue::Str(s)) if s == slot)).unwrap();
            match row.get("verify") {
                Some(pm_pycompat::pyjson::JValue::Str(text)) => Some(text.clone()),
                None => None,
                other => panic!("{other:?}"),
            }
        }
    }

    /// `test_view_repo_shows_repo_value_and_each_slot`, `test_view_repo_after_a_value_shows_the_repo_source`.
    #[test]
    fn view_repo_lists_each_slot_and_the_source() {
        let f = Fixture::new();
        let before = f.snapshot();
        let (code, out, _, commits) = f.run("app", None);
        assert_eq!((code, commits), (0, 0));
        assert!(out.contains("저장소 app 검증 값: (정하지 않음)\n  work/app_1: (정하지 않음)\n  work/app_2: command: make two (출처: 슬롯)\n"), "{out}");
        assert!(!out.contains("work/web_1"));
        assert!(out.contains("pm config verify app none") && out.contains("pm config verify app \"command: <명령>\""));
        assert_eq!(f.snapshot(), before);
        assert_eq!(f.run("app", Some("command: make check")).0, 0);
        let (_, out, _, _) = f.run("app", None);
        assert!(out.contains("저장소 app 검증 값: command: make check") && out.contains("work/app_1: command: make check (출처: 저장소)"), "{out}");
        assert!(!out.contains("정하는 명령"));
    }

    /// CI 명령과 릴리즈 명령은 저마다의 칸만 바꾸고 다시 보인다. `none` 은 지운다. 표를 깨는 값, 빈 값, 슬롯, 모르는 저장소는 아무것도 바꾸지 않는다.
    #[test]
    fn ci_and_release_commands_are_written_to_their_own_cells() {
        let f = Fixture::new();
        let set = |kind: &RepoCommand, target: &str, command: &str| {
            let real = RealGit::new(&f.home.env).unwrap();
            let code = write_command(&f.home.ctx(&real), target, kind, command).unwrap().code();
            let (out, err) = f.home.take();
            (code, format!("{out}{err}"))
        };
        assert!(f.run("app", None).1.ends_with("CI: 없음\n릴리즈: 없음\n확인할 명령: (정하지 않음)\n"));
        let before = f.snapshot();
        for kind in [CI, RELEASE] {
            for (target, command, why) in [("app", "a | b", "`|`"), ("app", "a\nb", "개행"), ("app", " ", "빈 값"), ("work/app_1", "x", "저장소에만"), ("ghost", "x", "행이 없다")] {
                let (code, text) = set(&kind, target, command);
                assert!(code == 1 && text.contains(why), "{target} {command:?}: {code} {text}");
                assert_eq!(f.snapshot(), before, "{target} {command:?}");
            }
        }
        assert_eq!(set(&CI, "app", "wait-ci --all"), (0, "✓ areas.md ci 갱신: app  없음 → wait-ci --all (원격이 없어 커밋까지)\n".into()));
        assert_eq!(f.snapshot().0, before.0.replace("| main |  | me |\r\n| web", "| main |  | me | wait-ci --all |\r\n| web"));
        assert!(f.run("app", None).1.ends_with("CI: wait-ci --all\n릴리즈: 없음\n확인할 명령: (정하지 않음)\n"));
        assert_eq!(set(&RELEASE, "app", "node tools/release.mjs --"), (0, "✓ areas.md release 갱신: app  없음 → node tools/release.mjs -- (원격이 없어 커밋까지)\n".into()));
        assert_eq!(f.run("app", Some("none")).0, 0);
        assert!(f.run("app", None).1.ends_with("CI: wait-ci --all\n릴리즈: node tools/release.mjs --\n확인할 명령: (정하지 않음)\n"), "검증 값을 바꿔도 남는다");
        assert_eq!((set(&CI, "app", "none").0, set(&RELEASE, "app", "none").0), (0, 0));
        assert!(f.run("app", None).1.ends_with("CI: 없음\n릴리즈: 없음\n확인할 명령: (정하지 않음)\n"));
    }

    /// `test_view_slot_shows_slot_repo_and_effective` — 백슬래시·끝 구분자 표기도 같은 슬롯이다.
    #[test]
    fn view_slot_shows_slot_repo_and_effective() {
        let f = Fixture::new();
        let before = f.snapshot();
        let (code, out, _, _) = f.run("work/app_2", None);
        assert_eq!(code, 0);
        assert_eq!(
            out,
            "슬롯 work/app_2 (repo=app)\n  슬롯 값: command: make two\n  저장소 값: (정하지 않음)\n  적용 값: command: make two (출처: 슬롯)\n"
        );
        let (code, out, _, _) = f.run("work\\app_1/", None);
        assert_eq!(code, 0);
        assert!(out.contains("슬롯 값: (물려받음)") && out.contains("적용 값: (정하지 않음)") && out.contains("정하는 명령: `pm config verify work/app_1 none`"));
        assert_eq!(f.snapshot(), before);
    }

    /// `test_write_repo_sets_the_cell_and_syncs_once`, `test_write_repo_again_shows_the_old_value` — 칸만 바뀌고(CRLF·다른 행·표 밖 글
    /// 그대로) 커밋은 쓰기마다 하나.
    #[test]
    fn write_repo_sets_the_cell_and_syncs_once() {
        let f = Fixture::new();
        let old = f.home.read(AREAS);
        let (code, out, _, commits) = f.run("app", Some("command :  make check  "));
        assert_eq!((code, commits), (0, 1));
        assert_eq!(out, "✓ areas.md verify 갱신: app  (정하지 않음) → command: make check (원격이 없어 커밋까지)\n");
        let new = f.home.read(AREAS);
        let (old_lines, new_lines): (Vec<&str>, Vec<&str>) = (old.split("\r\n").collect(), new.split("\r\n").collect());
        assert!(new_lines[6].starts_with("| app |  | git@h:me/app.git | command: make check | me |"), "{new}");
        for index in [0, 1, 2, 3, 4, 5, 7, 8, 9, 10] {
            assert_eq!(new_lines[index], old_lines[index]);
        }
        let (code, out, _, commits) = f.run("app", Some("none"));
        assert_eq!((code, commits), (0, 1));
        assert_eq!(out, "✓ areas.md verify 갱신: app  command: make check → none (원격이 없어 커밋까지)\n");
    }

    /// `test_write_slot_stores_the_rendered_value`, `test_write_slot_accepts_a_pipe`, `test_inherit_removes_the_slot_value`,
    /// `test_inherit_on_a_slot_without_a_value_is_fine` — 슬롯 쓰기는 대여 행만 바꾸고 board 동기를 부르지 않는다.
    #[test]
    fn write_slot_and_inherit() {
        let f = Fixture::new();
        let areas = f.home.read(AREAS);
        let (code, out, _, commits) = f.run("work/app_1", Some("command:make slot"));
        assert_eq!((code, commits), (0, 0));
        assert_eq!(out, "✓ 슬롯 work/app_1 verify 갱신: (물려받음) → command: make slot\n");
        assert_eq!(f.slot_verify("work/app_1").as_deref(), Some("command: make slot"));
        assert_eq!(f.slot_verify("work/app_2").as_deref(), Some("command: make two"));
        assert_eq!(f.slot_verify("work/web_1"), None);
        assert_eq!(f.home.read(AREAS), areas);
        assert_eq!(f.run("work/app_1", Some("command: make test | tee log")).0, 0);
        assert_eq!(f.slot_verify("work/app_1").as_deref(), Some("command: make test | tee log"));
        let (code, out, _, _) = f.run("work/app_2", Some("  inherit "));
        assert_eq!(code, 0);
        assert_eq!(out, "✓ 슬롯 work/app_2 verify 지움 (저장소 값을 물려받는다)\n");
        assert_eq!(f.slot_verify("work/app_2"), None);
        assert_eq!(f.run("work/web_1", Some("inherit")).0, 0);
        assert_eq!(f.slot_verify("work/web_1"), None);
    }

    /// `test_refusals_change_no_file`(21펼침) — `[중단]` 글, 두 파일의 바이트 그대로, board 동기 없음.
    #[test]
    fn refusals_change_no_file() {
        let f = Fixture::new();
        let cases: [(&str, Option<&str>, &str); 21] = [
            ("ghost", None, "areas.md 에 repo 'ghost' 행이 없다"),
            ("ghost", Some("none"), "areas.md 에 repo 'ghost' 행이 없다"),
            ("app_1", None, "슬롯이면 work/app_1 처럼 work/ 를 붙여 적는다"),
            ("app_1", Some("none"), "슬롯이면 work/app_1 처럼 work/ 를 붙여 적는다"),
            ("../x", Some("none"), "슬롯 '../x' 의 대여 기록이 없다"),
            ("bad name", None, "형식 위반"),
            ("x.y", None, "형식 위반"),
            ("work/app_9", None, "슬롯 'work/app_9' 의 대여 기록이 없다"),
            ("work/app_9", Some("none"), "슬롯 'work/app_9' 의 대여 기록이 없다"),
            ("app", Some(""), "빈 값은 쓸 수 없다"),
            ("app", Some("   "), "빈 값은 쓸 수 없다"),
            ("work/app_1", Some(""), "빈 값은 쓸 수 없다"),
            ("app", Some("inherit"), "저장소 값에는 `inherit` 를 쓸 수 없다"),
            ("app", Some("command: a | b"), "파이프 문자"),
            ("app", Some("make test"), "모르는 검증 방법 'make test'"),
            ("app", Some("user"), "사용자 확인은 다음 판"),
            ("app", Some("command+user: make"), "사용자 확인은 다음 판"),
            ("app", Some("command:"), "명령이 비었다"),
            ("app", Some("command: a\nb"), "줄바꿈"),
            ("work/app_1", Some("Command: x"), "모르는 검증 방법 'Command'"),
            ("work/app_1", Some("none: x"), "명령을 받지 않는다"),
        ];
        for (target, value, words) in cases {
            let before = f.snapshot();
            let (code, _, err, commits) = f.run(target, value);
            assert_eq!((code, commits), (1, 0), "{target} {value:?}");
            assert!(err.starts_with("[중단] ") && err.contains(words), "{target} {value:?}: {err}");
            assert_eq!(f.snapshot(), before, "{target} {value:?}");
        }
    }

    /// `test_view_stops_on_a_hand_edited_bad_repo_cell`, `test_view_stops_on_a_hand_edited_bad_slot_value` — 손으로 고친 틀린 값은 보기에서
    /// 멈추고 고치는 명령을 안내한다. 틀린 저장소 값은 새 값으로 덮어 고칠 수 있다.
    #[test]
    fn view_stops_on_hand_edited_bad_values() {
        let f = Fixture::new();
        std::fs::write(
            f.home.path(AREAS),
            AREAS_TEXT.replace("| app |  | git@h:me/app.git |  | me |", "| app |  | git@h:me/app.git | pytest -q | me |"),
        )
        .unwrap();
        let (code, _, err, _) = f.run("app", None);
        assert_eq!(code, 1);
        assert!(err.contains("[중단] app 의 저장소 값 'pytest -q'") && err.contains("pm config verify app <값>"), "{err}");
        let (code, _, err, _) = f.run("work/app_1", None);
        assert!(code == 1 && err.contains("pm config verify app <값>"), "{err}");
        let (code, out, _, _) = f.run("app", Some("none"));
        assert_eq!(code, 0);
        assert!(out.contains("app  pytest -q → none"), "{out}");
        let g = Fixture::new();
        let text = g.home.read(LEASES).replacen("\"verify\": \"command: make two\"", "\"verify\": \"pytest -q\"", 1);
        std::fs::write(leases_file(&g.home.home), text).unwrap();
        let (code, _, err, _) = g.run("work/app_2", None);
        assert!(code == 1 && err.contains("work/app_2 의 슬롯 값 'pytest -q'") && err.contains("pm config verify work/app_2 <값>"), "{err}");
        let (code, _, err, _) = g.run("app", None);
        assert!(code == 1 && err.contains("pm config verify work/app_2 <값>"), "{err}");
    }

    /// `test_duplicate_repo_rows_refuse_the_write`.
    #[test]
    fn duplicate_repo_rows_refuse_the_write() {
        let f = Fixture::new();
        std::fs::write(f.home.path(AREAS), AREAS_TEXT.replace("\r\n\r\n끝 글.", "\r\n| app |  | git@h:me/app2.git |  | me | main |  | me |\r\n\r\n끝 글."))
            .unwrap();
        let before = f.snapshot();
        let (code, _, err, commits) = f.run("app", Some("none"));
        assert_eq!((code, commits), (1, 0));
        assert!(err.contains("행이 2개 있다(중복)"), "{err}");
        assert_eq!(f.snapshot(), before);
    }
}
