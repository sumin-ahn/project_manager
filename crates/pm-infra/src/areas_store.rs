//! areas.md 행 더하기·칸 고치기·저장소별 읽기와 PM 홈 자기 행 좌표 (Python `infra/areas_store.py` 의 쓰기·저장소별 읽기,
//! `app/areas_registry.py` 의 `areas_append`·`areas_set_cell`·`self_repo_git`·`self_repo_coordinates`).
//!
//! areas.md 를 쓰는 자리는 보드 잠금 안이다(`_locked` 꼴은 잠금을 쥔 호출부용). PM 홈은 자기 git 저장소의 최상위여야 하고
//! 원격 연결은 없어도 된다(사용자 결정 2026-12-10). 그래서 홈 git 을 묻는 자리는 저장소가 아니거나 최상위가 아니거나 git 명령이
//! 실패하면 `HomeGitError` 로 멈춘다(Python 은 None 으로 넘긴다, D14).

use crate::fs::{append_atomic, board_lock, is_absent, read_bytes, read_text_keep_newlines, write_atomic, FsError};
use crate::git::{GitError, GitOutput, GitRunner, BOARD_GIT_TIMEOUT};
use crate::paths::{areas_file, display, resolve_lenient};
use crate::stores::areas_rows;
use pm_core::areas_rules::{
    areas_new_file_text, areas_set_cell_text, origin_has_secret_userinfo, protected_branches, registered_repos, row_for_prefix,
    row_for_repo, row_get, AreasCellError, AREAS_CELL_BREAKERS, AREAS_COLUMNS, SYMREF_BRANCH_PREFIX,
};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::ticket_rules::fold_lookup;
use pm_pycompat::pyfmt::{py_splitlines, py_strip};
use std::collections::BTreeSet;
use std::path::Path;

/// 새 행의 칸. 빈 글은 빈 칸이다. `verify` 칸은 늘 비운다(검증 값을 쓰는 길은 `pm-config verify` 하나다).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewAreaRow<'a> {
    pub repo: &'a str,
    pub prefix: &'a str,
    pub git: &'a str,
    pub owner: &'a str,
    pub base: &'a str,
    pub protected: &'a str,
    pub area_owner: &'a str,
}

/// 칸 고치기의 결과 — (옛 값, 새 값) 또는 표 판정 거절. 바깥 `Result` 는 잠금·읽기·쓰기 실패다.
pub type CellOutcome = Result<(String, String), AreasCellError>;

/// 원격 이름 목록(한 줄에 이름 하나). "origin 없음" 을 `remote get-url origin` 의 종료 코드로 읽지 않는다(git 2.25 는 128, 2.43 은 2).
const REMOTE_LIST_ARGS: [&str; 1] = ["remote"];
const ORIGIN_NAME: &str = "origin";
/// `git symbolic-ref -q HEAD` 의 "분리된 HEAD" 종료 코드.
const DETACHED_HEAD_CODE: i32 = 1;
const TOPLEVEL_ARGS: [&str; 2] = ["rev-parse", "--show-toplevel"];
const ORIGIN_ARGS: [&str; 3] = ["remote", "get-url", "origin"];
const SYMREF_ARGS: [&str; 3] = ["symbolic-ref", "-q", "HEAD"];
/// `[중단]` 글의 고치는 방법 문장(3단계 설계 초안 7.10). R6-05 의 `--into` 거절 글 N1·N2 도 쓴다.
pub const HOME_GIT_RULE: &str = "PM 홈은 자기 git 저장소의 최상위여야 합니다(원격 연결은 없어도 됩니다).";

fn fs_engine(error: FsError) -> EngineError {
    error.into()
}

/// `areas_append(home, …)` — 보드 잠금 안에서 행 하나를 더한다(파일이 없으면 머리와 함께 만든다).
pub fn areas_append(home: &Home, row: &NewAreaRow) -> Result<(), PmError> {
    board_lock(home, || areas_append_locked(home, row).map_err(PmError::from))
}

/// `_areas_append_locked` — 보드 잠금을 쥔 호출부용. 없으면 새 파일 글과 행을 한 번에 원자 쓰기, 있으면 행을 덧붙인다. 파일이
/// 비지 않았고 `\n` 으로 끝나지 않으면 행 앞에 `\n` 을 쓴다(Python 판은 마지막 행에 붙인다, D13).
pub fn areas_append_locked(home: &Home, row: &NewAreaRow) -> Result<(), EngineError> {
    let af = areas_file(home)?;
    let line = format!(
        "| {} | {} | {} |  | {} | {} | {} | {} |\n",
        row.repo, row.prefix, row.git, row.owner, row.base, row.protected, row.area_owner
    );
    let current = match read_bytes(&af) {
        Ok(current) => current,
        Err(FsError::Io { error, .. }) if is_absent(&error) => {
            return write_atomic(&af, format!("{}{line}", areas_new_file_text()).as_bytes()).map_err(fs_engine);
        }
        Err(error) => return Err(fs_engine(error)),
    };
    let text = match current.last() {
        Some(last) if *last != b'\n' => format!("\n{line}"),
        _ => line,
    };
    append_atomic(&af, &text).map_err(fs_engine)
}

/// `areas_set_cell(home, repo, column, value)` — 보드 잠금 안에서 `repo` 행의 `column` 칸을 `value`(앞뒤 공백을 뗀 값)로 바꾼다.
pub fn areas_set_cell(home: &Home, repo: &str, column: &str, value: &str) -> Result<CellOutcome, PmError> {
    board_lock(home, || areas_set_cell_locked(home, repo, column, value).map_err(PmError::from))
}

/// `_areas_set_cell_locked` — 보드 잠금을 쥔 호출부용. 칸 이름과 값을 먼저 보고, 글이 바뀔 때만 원자 쓰기 한다(같은 값이면
/// 쓰지 않는다. 행 꼴이 정식이 아니면 같은 값이라도 다시 쓴다). 접두 목록을 프로세스 안에 담아 두지 않으므로 지울 것이 없다.
pub fn areas_set_cell_locked(home: &Home, repo: &str, column: &str, value: &str) -> Result<CellOutcome, EngineError> {
    if !AREAS_COLUMNS.contains(&column) {
        return Ok(Err(AreasCellError::UnknownColumn(column.to_string())));
    }
    if value.contains(AREAS_CELL_BREAKERS) {
        return Ok(Err(AreasCellError::BadValue(value.to_string())));
    }
    let value = py_strip(value);
    let af = areas_file(home)?;
    let text = match read_text_keep_newlines(&af) {
        Ok(text) => text,
        Err(FsError::Io { error, .. }) if is_absent(&error) => String::new(),
        Err(error) => return Err(error.into()),
    };
    let (new_text, old_value) = match areas_set_cell_text(&text, repo, column, value) {
        Ok(changed) => changed,
        Err(refused) => return Ok(Err(refused)),
    };
    if new_text != text {
        write_atomic(&af, new_text.as_bytes()).map_err(fs_engine)?;
    }
    Ok(Ok((old_value, value.to_string())))
}

/// `_repo_protected(home, repo)` — 그 저장소의 보호 브랜치 목록(행 없음·칸 없음·빈 값이면 기본값).
pub fn repo_protected(home: &Home, repo: &str) -> Result<Vec<String>, EngineError> {
    Ok(protected_branches(row_for_repo(&areas_rows(home)?, repo)))
}

fn repo_cell(home: &Home, repo: &str, column: &str) -> Result<Option<String>, EngineError> {
    let rows = areas_rows(home)?;
    Ok(row_for_repo(&rows, repo).and_then(|row| row_get(row, column)).filter(|value| !value.is_empty()).map(str::to_string))
}

/// `_repo_base(home, repo)` — 그 저장소의 `base` 칸(행 없음·칸 없음·빈 값이면 None).
pub fn repo_base(home: &Home, repo: &str) -> Result<Option<String>, EngineError> {
    repo_cell(home, repo, "base")
}

/// `_repo_verify(home, repo)` — 그 저장소의 `verify` 칸 원문(행 없음·칸 없음·빈 값이면 None). 표기 판정은 하지 않는다.
pub fn repo_verify(home: &Home, repo: &str) -> Result<Option<String>, EngineError> {
    repo_cell(home, repo, "verify")
}

/// `registered_prefixes(home)` — 접두 칸이 빈 글이 아닌 행의 접두 집합(이름 순). 등록부가 없으면 빈 집합.
pub fn registered_prefixes(home: &Home) -> Result<BTreeSet<String>, EngineError> {
    Ok(areas_rows(home)?.iter().filter_map(|row| row_get(row, "prefix")).filter(|p| !p.is_empty()).map(str::to_string).collect())
}

/// `registered_repos(home)` — 저장소 칸이 빈 글이 아닌 행의 저장소 이름 집합.
pub fn registered_repo_names(home: &Home) -> Result<BTreeSet<String>, EngineError> {
    Ok(registered_repos(&areas_rows(home)?))
}

/// `id_prefix(home, override)` — 명시값은 등록 접두에 대소문자 접어 맞으면 그 표기, 없으면 명시값. 명시값이 없고 등록 접두가
/// 정확히 하나면 그것, 아니면 None.
pub fn id_prefix(home: &Home, override_: Option<&str>) -> Result<Option<String>, EngineError> {
    let registered = registered_prefixes(home)?;
    if let Some(explicit) = override_.filter(|value| !value.is_empty()) {
        return Ok(Some(fold_lookup(explicit, registered.iter().map(String::as_str)).unwrap_or(explicit).to_string()));
    }
    Ok(if registered.len() == 1 { registered.into_iter().next() } else { None })
}

/// `_areas_row_for_prefix(home, prefix) is not None` — 접두 칸이 정확히 같은 행이 있는가.
pub fn prefix_registered(home: &Home, prefix: &str) -> Result<bool, EngineError> {
    Ok(row_for_prefix(&areas_rows(home)?, prefix).is_some())
}

/// `_areas_git_url(home, repo)` — 그 저장소의 `git` 칸(bare 를 다시 받을 주소). 행 없음·칸 없음·빈 값이면 None, 같은 저장소의
/// 행이 여럿이면 첫 행.
pub fn areas_git_url(home: &Home, repo: &str) -> Result<Option<String>, EngineError> {
    repo_cell(home, repo, "git")
}

/// `_areas_protected_cell(home, repo)` — 그 저장소 행의 `protected` 칸 원문(출처 판정용). 행 없음은 None, 칸 없음·빈 칸은
/// `Some("")`.
pub fn repo_protected_cell(home: &Home, repo: &str) -> Result<Option<String>, EngineError> {
    let rows = areas_rows(home)?;
    Ok(row_for_repo(&rows, repo).map(|row| row_get(row, "protected").unwrap_or_default().to_string()))
}

// ── PM 홈 자기 행 좌표 ───────────────────────────────────────────────────

/// 홈 git 을 묻다 멈춘 까닭. 앞 셋은 `[중단]` 글(종료 코드 1), `Git`·`Resolve` 는 엔진 오류다.
#[derive(Debug)]
pub enum HomeGitError {
    /// `rev-parse --show-toplevel` 이 0 이 아닌 종료 코드(저장소가 아님, git 설정 손상, 소유자 검사 등).
    NotRepository { home: String, git_message: String },
    /// 홈이 다른 저장소 안의 폴더다.
    NotTop { home: String, top: String },
    /// git 명령이 정해진 종료 코드 밖으로 끝났다.
    Command { home: String, args: String, code: i32, git_message: String },
    /// git 을 띄우지 못했거나 시간 제한을 넘었다.
    Git(GitError),
    /// 최상위나 홈 경로를 풀지 못했다(권한·고리 링크 등).
    Resolve(EngineError),
}

impl std::fmt::Display for HomeGitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HomeGitError::NotRepository { home, git_message } => write!(
                f,
                "[중단] PM 홈이 git 저장소가 아닙니다: {home}. {HOME_GIT_RULE} {home} 에서 git init 을 하고 다시 실행하세요. (git: {git_message})"
            ),
            HomeGitError::NotTop { home, top } => write!(
                f,
                "[중단] PM 홈이 자기 git 저장소의 최상위가 아닙니다: {home}(이 폴더를 담은 저장소의 최상위: {top}). {HOME_GIT_RULE} {home} 에서 git init 을 하고 다시 실행하세요."
            ),
            HomeGitError::Command { home, args, code, git_message } => {
                write!(f, "[중단] git {args} 가 종료 코드 {code} 로 끝났습니다: {home}. (git: {git_message})")
            }
            HomeGitError::Git(error) => write!(f, "{error}"),
            HomeGitError::Resolve(error) => write!(f, "{}: {}", error.kind, error.detail),
        }
    }
}

impl From<HomeGitError> for PmError {
    fn from(error: HomeGitError) -> Self {
        match error {
            HomeGitError::Git(error) => PmError::Engine(error.into()),
            HomeGitError::Resolve(error) => PmError::Engine(error),
            refused => PmError::Reject(refused.to_string()),
        }
    }
}

/// 표준 오류의 첫 줄(앞뒤 공백을 뗀 글의 첫 줄, 없으면 빈 글).
fn first_stderr_line(output: &GitOutput) -> String {
    py_splitlines(py_strip(&output.stderr), false).first().copied().unwrap_or("").to_string()
}

fn run_home_git(runner: &dyn GitRunner, home: &Home, args: &[&str]) -> Result<GitOutput, HomeGitError> {
    runner.run(&home.root, args, &[], Some(BOARD_GIT_TIMEOUT)).map_err(HomeGitError::Git)
}

fn command_failure(home: &Home, args: &[&str], output: &GitOutput) -> HomeGitError {
    HomeGitError::Command {
        home: display(&home.root),
        args: args.join(" "),
        code: output.code,
        git_message: first_stderr_line(output),
    }
}

/// 홈이 자기 git 저장소의 최상위인가(`rev-parse --show-toplevel` 한 번). 저장소가 아니면 `NotRepository`, 다른 저장소 안의
/// 폴더면 `NotTop` 이다(PM 홈은 git 저장소, 사용자 결정 2026-12-10). `self_repo_git` 의 앞 단계이고 현황 JSON 의 홈 git 절이 부른다.
pub fn require_home_git_top(runner: &dyn GitRunner, home: &Home) -> Result<(), HomeGitError> {
    let toplevel = run_home_git(runner, home, &TOPLEVEL_ARGS)?;
    if toplevel.code != 0 {
        return Err(HomeGitError::NotRepository { home: display(&home.root), git_message: first_stderr_line(&toplevel) });
    }
    let top = py_strip(&toplevel.stdout);
    // 최상위 = 절대 경로이고 풀린 경로가 홈과 같음. 절대 경로가 아닌 출력(빈 줄, Windows 에서 Cygwin·MSYS2 git 의 꼴)은 풀지 않고
    // 받은 그대로 적는다. 풀린 최상위는 홈 경로와 같은 꼴로 적는다(Python `Path(top).resolve()`. Windows 의 git 은 `/` 로 찍는다).
    if !Path::new(top).is_absolute() {
        return Err(HomeGitError::NotTop { home: display(&home.root), top: top.to_string() });
    }
    let resolved_top = resolve_lenient(Path::new(top)).map_err(HomeGitError::Resolve)?;
    if resolved_top != resolve_lenient(&home.root).map_err(HomeGitError::Resolve)? {
        return Err(HomeGitError::NotTop { home: display(&home.root), top: display(&resolved_top) });
    }
    Ok(())
}

/// `self_repo_git(home)` — 이 홈의 git 좌표: `origin` 주소, origin 이 없으면(`git remote` 목록에 없음·빈 주소) 홈의 절대 경로.
/// 주소는 목록에 origin 이 있을 때만 `remote get-url origin` 으로 묻는다. 두 조회의 0 아닌 종료는 `HomeGitError::Command` 다. 홈이
/// 자기 저장소의 최상위가 아니면 `HomeGitError` 다. 값은 자격 증명을 담을 수 있어 호출부가 출력하지 않는다.
pub fn self_repo_git(runner: &dyn GitRunner, home: &Home) -> Result<String, HomeGitError> {
    require_home_git_top(runner, home)?;
    let remotes = run_home_git(runner, home, &REMOTE_LIST_ARGS)?;
    if remotes.code != 0 {
        return Err(command_failure(home, &REMOTE_LIST_ARGS, &remotes));
    }
    if !py_splitlines(&remotes.stdout, false).into_iter().any(|name| name == ORIGIN_NAME) {
        return Ok(display(&home.root));
    }
    let origin = run_home_git(runner, home, &ORIGIN_ARGS)?;
    if origin.code != 0 {
        return Err(command_failure(home, &ORIGIN_ARGS, &origin));
    }
    let url = py_strip(&origin.stdout);
    Ok(if url.is_empty() { display(&home.root) } else { url.to_string() })
}

/// `self_repo_coordinates(home)` — 자기 행에 적을 (git, base). base 는 `symbolic-ref` 의 `refs/heads/` 뒤 이름(커밋 0개에서도
/// 풀린다). 분리된 HEAD(종료 코드 1)·브랜치가 아닌 참조, http·https 주소의 사용자 정보, 칸을 깨는 글자는 None 이다.
pub fn self_repo_coordinates(runner: &dyn GitRunner, home: &Home) -> Result<Option<(String, String)>, HomeGitError> {
    let git_url = self_repo_git(runner, home)?;
    let symref = run_home_git(runner, home, &SYMREF_ARGS)?;
    let base = match symref.code {
        0 => match py_strip(&symref.stdout).strip_prefix(SYMREF_BRANCH_PREFIX) {
            Some(base) => base.to_string(),
            None => return Ok(None),
        },
        DETACHED_HEAD_CODE => return Ok(None),
        _ => return Err(command_failure(home, &SYMREF_ARGS, &symref)),
    };
    if origin_has_secret_userinfo(&git_url) || [&git_url, &base].iter().any(|value| value.contains(AREAS_CELL_BREAKERS)) {
        return Ok(None);
    }
    Ok(Some((git_url, base)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::scripted::{ok, ScriptedGit};
    use crate::tempdir::TempDir;

    fn home_in(dir: &Path) -> Home {
        std::fs::create_dir_all(dir.join(".project_manager/board/tickets")).unwrap();
        crate::paths::home_at(dir, None, None).unwrap()
    }

    fn row<'a>(repo: &'a str, prefix: &'a str) -> NewAreaRow<'a> {
        NewAreaRow { repo, prefix, git: "", owner: "me", base: "", protected: "", area_owner: "" }
    }

    fn areas_text(home: &Home) -> String {
        std::fs::read_to_string(areas_file(home).unwrap()).unwrap()
    }

    /// 보드 폴더가 분리된 홈은 board 안 areas.md 에 쓰고 바깥 자리에는 쓰지 않는다(test_board_root 옮김). 끝 줄바꿈 없는 파일에
    /// 행을 더하면 줄바꿈 뒤에 쓴다(D13).
    #[test]
    fn append_follows_board_root_and_starts_a_new_line() {
        let d = TempDir::new();
        let home = home_in(d.path());
        areas_append(&home, &row("pay", "PAY")).unwrap();
        let inside = d.path().join(".project_manager/board/areas.md");
        assert_eq!(areas_file(&home).unwrap(), inside);
        assert!(!d.path().join(".project_manager/areas.md").exists());
        assert_eq!(areas_text(&home), format!("{}| pay | PAY |  |  | me |  |  |  |\n", areas_new_file_text()));
        std::fs::write(&inside, "| repo | prefix |\n|---|---|\n| a | A |").unwrap();
        areas_append(&home, &NewAreaRow { git: "g", base: "main", protected: "main", area_owner: "o", ..row("b", "B") }).unwrap();
        assert_eq!(areas_text(&home), "| repo | prefix |\n|---|---|\n| a | A |\n| b | B | g |  | me | main | main | o |\n");
    }

    /// 같은 값이면 쓰지 않는다 — 임시 파일 자리를 폴더로 막아도 성공한다(test_board_per_repo 옮김). 바뀌는 값은 쓰기가
    /// 막혀 실패한다(대조군). 원자 쓰기는 하드 링크의 옛 바이트를 지킨다.
    #[test]
    fn same_value_does_not_write_and_changes_replace_atomically() {
        let d = TempDir::new();
        let home = home_in(d.path());
        areas_append(&home, &NewAreaRow { protected: "main", ..row("service-a", "") }).unwrap();
        let af = areas_file(&home).unwrap();
        let before = areas_text(&home);
        let temp = af.with_file_name("areas.md.tmp");
        std::fs::create_dir(&temp).unwrap();
        assert_eq!(areas_set_cell(&home, "service-a", "protected", " main ").unwrap(), Ok(("main".into(), "main".into())));
        assert_eq!(areas_text(&home), before);
        assert!(areas_set_cell(&home, "service-a", "protected", "release").is_err(), "대조군: 바뀌는 값은 쓰기를 탄다");
        std::fs::remove_dir(&temp).unwrap();
        let hard_link = d.path().join("hard-link.md");
        std::fs::hard_link(&af, &hard_link).unwrap();
        assert_eq!(areas_set_cell(&home, "service-a", "protected", "release").unwrap(), Ok(("main".into(), "release".into())));
        assert_eq!(std::fs::read_to_string(&hard_link).unwrap(), before);
        assert!(areas_text(&home).ends_with("| service-a |  |  |  | me |  | release |  |\n"));
        assert!(!temp.exists());
        // 표 판정 거절은 안쪽 결과다(쓰지 않는다).
        let refused = [
            (areas_set_cell(&home, "nope", "base", "x").unwrap(), "AreasRepoNotFound"),
            (areas_set_cell(&home, "service-a", "colour", "x").unwrap(), "ValueError"),
            (areas_set_cell(&home, "service-a", "base", "a|b").unwrap(), "ValueError"),
        ];
        for (outcome, name) in refused {
            assert_eq!(outcome.unwrap_err().type_name(), name);
        }
        assert_eq!(repo_protected(&home, "service-a").unwrap(), ["release"]);
        assert_eq!(repo_protected(&home, "nope").unwrap(), ["main", "master", "develop"]);
        assert_eq!(repo_base(&home, "service-a").unwrap(), None);
    }

    /// D7: 고리 링크 areas.md 는 OS 오류다(Python 은 없는 파일로 보아 `repo 행이 없다`).
    #[cfg(unix)]
    #[test]
    fn looped_areas_file_is_an_os_error() {
        let d = TempDir::new();
        let home = home_in(d.path());
        let af = areas_file(&home).unwrap();
        std::os::unix::fs::symlink(&af, &af).unwrap();
        let error = areas_set_cell(&home, "a", "base", "x").unwrap_err();
        match error {
            PmError::Engine(error) => {
                assert_eq!(error.kind, "OSError");
                #[cfg(target_os = "linux")]
                assert!(error.detail.starts_with("[Errno 40] Too many levels of symbolic links: "), "{}", error.detail);
            }
            other => panic!("{other:?}"),
        }
        assert!(areas_append(&home, &row("a", "A")).is_err());
    }

    /// areas.md 가 끊긴 링크면 링크를 따라가지 않고 일반 파일(머리와 행)로 바꾼다. 링크 대상(홈 밖)은 생기지 않는다(Python 판은
    /// 링크를 따라 대상에 쓴다, 수정 라운드 F-003 의 다른 동작 행).
    #[cfg(unix)]
    #[test]
    fn dangling_link_areas_file_is_replaced_not_followed() {
        let d = TempDir::new();
        let home = home_in(&d.path().join("home"));
        let af = areas_file(&home).unwrap();
        let outside = d.path().join("outside.md");
        std::os::unix::fs::symlink(&outside, &af).unwrap();
        areas_append(&home, &row("a", "A")).unwrap();
        assert!(!std::fs::symlink_metadata(&af).unwrap().file_type().is_symlink(), "링크가 남았다");
        assert_eq!(areas_text(&home), format!("{}| a | A |  |  | me |  |  |  |\n", areas_new_file_text()));
        assert!(std::fs::symlink_metadata(&outside).is_err(), "링크 대상이 생겼다");
    }

    fn scripted_home() -> (TempDir, Home) {
        let d = TempDir::new();
        let home = home_in(d.path());
        (d, home)
    }

    /// 가짜 실행기로 갈래를 본다: 저장소 아님·최상위 아님, 원격 목록에 origin 없음(주소를 묻지 않는다)·있음·빈 주소, 목록 128·주소
    /// 128, symbolic-ref 1·128, 사용자 정보, 칸을 깨는 글자.
    #[test]
    fn home_git_branches_with_a_scripted_runner() {
        let (_d, home) = scripted_home();
        let root = display(&home.root);
        let top_line = format!("{root}\n");
        let top = move || ok(0, &top_line, "");
        let not_repo = ScriptedGit::new().answer(&TOPLEVEL_ARGS, || ok(128, "", "fatal: not a git repository (or any of the parent directories): .git\nsecond\n"));
        let error = self_repo_git(&not_repo, &home).unwrap_err();
        let text = error.to_string();
        assert_eq!(
            text,
            format!("[중단] PM 홈이 git 저장소가 아닙니다: {root}. PM 홈은 자기 git 저장소의 최상위여야 합니다(원격 연결은 없어도 됩니다). {root} 에서 git init 을 하고 다시 실행하세요. (git: fatal: not a git repository (or any of the parent directories): .git)")
        );
        match PmError::from(error) {
            PmError::Reject(message) => assert!(message.starts_with("[중단] PM 홈이 git 저장소가 아닙니다")),
            other => panic!("{other:?}"),
        }
        let parent = display(home.root.parent().unwrap());
        let nested = ScriptedGit::new().answer(&TOPLEVEL_ARGS, move || ok(0, &format!("{parent}\n"), ""));
        assert!(matches!(self_repo_git(&nested, &home).unwrap_err(), HomeGitError::NotTop { .. }));
        // 목록에 origin 이 없으면(빈 목록, 다른 이름만, `origin` 을 앞붙임으로 가진 이름) 주소를 묻지 않는다.
        for remotes in ["", "upstream\n", "origin2\nmy-origin\n"] {
            let runner = ScriptedGit::new().answer(&TOPLEVEL_ARGS, top.clone()).answer(&REMOTE_LIST_ARGS, move || ok(0, remotes, ""));
            assert_eq!(self_repo_git(&runner, &home).unwrap(), root, "{remotes:?}");
            assert_eq!(runner.count(&ORIGIN_ARGS), 0, "{remotes:?}");
        }
        let cases: [(&str, &str, Option<String>); 3] = [
            ("origin\n", "\n", Some(root.clone())),
            ("origin\n", " git@h:me/a.git \n", Some("git@h:me/a.git".into())),
            ("upstream\norigin\n", "ssh://h/x\n", Some("ssh://h/x".into())),
        ];
        for (remotes, stdout, expected) in cases {
            let stdout = stdout.to_string();
            let runner = ScriptedGit::new()
                .answer(&TOPLEVEL_ARGS, top.clone())
                .answer(&REMOTE_LIST_ARGS, move || ok(0, remotes, ""))
                .answer(&ORIGIN_ARGS, move || ok(0, &stdout, ""));
            assert_eq!(self_repo_git(&runner, &home).ok(), expected);
            assert_eq!(runner.count(&ORIGIN_ARGS), 1);
        }
        let broken_list = ScriptedGit::new().answer(&TOPLEVEL_ARGS, top.clone()).answer(&REMOTE_LIST_ARGS, || ok(128, "", "fatal: bad config line 1\n"));
        assert_eq!(
            self_repo_git(&broken_list, &home).unwrap_err().to_string(),
            format!("[중단] git remote 가 종료 코드 128 로 끝났습니다: {root}. (git: fatal: bad config line 1)")
        );
        let broken = ScriptedGit::new()
            .answer(&TOPLEVEL_ARGS, top.clone())
            .answer(&REMOTE_LIST_ARGS, || ok(0, "origin\n", ""))
            .answer(&ORIGIN_ARGS, || ok(128, "", "fatal: bad config line 1\n"));
        assert_eq!(
            self_repo_git(&broken, &home).unwrap_err().to_string(),
            format!("[중단] git remote get-url origin 가 종료 코드 128 로 끝났습니다: {root}. (git: fatal: bad config line 1)")
        );
        let coordinates = |origin: &'static str, symref_code: i32, symref: &'static str| {
            let runner = ScriptedGit::new()
                .answer(&TOPLEVEL_ARGS, top.clone())
                .answer(&REMOTE_LIST_ARGS, || ok(0, "origin\n", ""))
                .answer(&ORIGIN_ARGS, move || ok(0, origin, ""))
                .answer(&SYMREF_ARGS, move || ok(symref_code, symref, "fatal: ref HEAD is not a symbolic ref\n"));
            self_repo_coordinates(&runner, &home)
        };
        assert_eq!(coordinates("ssh://git@h/x\n", 0, "refs/heads/main\n").unwrap(), Some(("ssh://git@h/x".into(), "main".into())));
        assert_eq!(coordinates("git@h:me/x.git", 1, "").unwrap(), None);
        assert_eq!(coordinates("git@h:me/x.git", 0, "refs/remotes/x\n").unwrap(), None);
        assert_eq!(coordinates("https://u:p@h/x", 0, "refs/heads/main\n").unwrap(), None);
        assert_eq!(coordinates("git@h:me/x.git", 0, "refs/heads/a|b\n").unwrap(), None);
        assert!(matches!(coordinates("git@h:me/x.git", 128, "").unwrap_err(), HomeGitError::Command { code: 128, .. }));
    }

    /// git 이 종료 코드 0 과 절대 경로가 아닌 최상위(빈 줄, 앞 `/` 없는 경로, Windows 에서 Cygwin·MSYS2 git 이 찍는 꼴)를
    /// 주면 경로를 풀지 않고 최상위 아님으로 멈춘다(panic 하지 않는다).
    #[test]
    fn relative_toplevel_output_is_not_top() {
        let (_d, home) = scripted_home();
        // 뒤 둘은 Windows 에서 절대 경로가 아니고 그 밖의 OS 에서는 홈이 아닌 절대 경로다. 두 OS 모두 최상위 아님이다.
        for stdout in ["\n", "c/Users/me/home\n", "  \n", "/c/Users/me/home\n", "/cygdrive/c/Users/me/home\n"] {
            let runner = ScriptedGit::new().answer(&TOPLEVEL_ARGS, move || ok(0, stdout, ""));
            match self_repo_git(&runner, &home).unwrap_err() {
                HomeGitError::NotTop { top, .. } => assert_eq!(top, py_strip(stdout), "{stdout:?}"),
                other => panic!("{stdout:?}: {other:?}"),
            }
        }
    }

    /// 최상위 아님 글의 최상위는 git 출력이 아니라 풀린 경로를 홈 경로와 같은 꼴로 적는다 — git 이 `/` 구분자로(unix 는 부모를 가리키는
    /// 링크 경로로) 돌려줘도 `display(resolve_lenient(부모))` 이다(Windows 에서 `D:/…` 와 `D:\…` 가 한 글에 섞이던 것, R6-05 F-001).
    #[test]
    fn not_top_names_the_toplevel_in_the_home_path_form() {
        let (d, home) = scripted_home();
        let parent = home.root.parent().unwrap().to_path_buf();
        // Windows 의 git 은 `\\?\` 앞붙임 없이 `/` 로 찍는다(시험 임시 폴더는 앞붙임이 붙은 꼴일 수 있다).
        #[cfg(windows)]
        let (given, expected) = {
            let plain = display(&parent).trim_start_matches(r"\\?\").to_string();
            (plain.replace('\\', "/"), plain)
        };
        #[cfg(unix)]
        let (given, expected) = {
            let link = d.path().join("parent-link");
            std::os::unix::fs::symlink(&parent, &link).unwrap();
            (display(&link), display(&resolve_lenient(&parent).unwrap()))
        };
        let _ = &d;
        assert_ne!(given, expected, "시험 전제: git 출력 꼴이 풀린 꼴과 달라야 한다");
        let runner = ScriptedGit::new().answer(&TOPLEVEL_ARGS, move || ok(0, &format!("{given}\n"), ""));
        let error = require_home_git_top(&runner, &home).unwrap_err();
        match &error {
            HomeGitError::NotTop { top, .. } => assert_eq!(top, &expected),
            other => panic!("{other:?}"),
        }
        assert!(error.to_string().contains(&format!("(이 폴더를 담은 저장소의 최상위: {expected})")), "{error}");
    }

    /// `require_home_git_top` 은 최상위 확인 한 번만 부르고(origin 을 묻지 않는다) 저장소 아님·최상위 아님을 가른다(R3-06 D4·D5).
    #[test]
    fn require_home_git_top_asks_only_the_toplevel() {
        let (_d, home) = scripted_home();
        let root = format!("{}\n", display(&home.root));
        let top = ScriptedGit::new().answer(&TOPLEVEL_ARGS, move || ok(0, &root, ""));
        require_home_git_top(&top, &home).unwrap();
        assert_eq!(top.count(&TOPLEVEL_ARGS), 1);
        let not_repo = ScriptedGit::new().answer(&TOPLEVEL_ARGS, || ok(128, "", "fatal: not a git repository\n"));
        assert!(matches!(require_home_git_top(&not_repo, &home).unwrap_err(), HomeGitError::NotRepository { .. }));
        let parent = format!("{}\n", display(home.root.parent().unwrap()));
        let nested = ScriptedGit::new().answer(&TOPLEVEL_ARGS, move || ok(0, &parent, ""));
        assert!(matches!(require_home_git_top(&nested, &home).unwrap_err(), HomeGitError::NotTop { .. }));
    }

    /// 실제 git: 평범한 폴더는 저장소 아님, 다른 저장소 안 폴더는 최상위 아님, origin 없는 최상위는 홈 경로와 브랜치
    /// (test_verification 바꿔 옮김: Python 은 앞 둘이 None).
    #[test]
    fn home_git_with_real_git() {
        let d = TempDir::new();
        let base = plain(d.path());
        let env = hermetic_env(&base);
        let git = crate::git::RealGit::new(&env).unwrap();
        let plain_home = home_in(&base.join("plain"));
        assert!(matches!(self_repo_git(&git, &plain_home).unwrap_err(), HomeGitError::NotRepository { .. }));
        let repo = base.join("repo");
        let repo_home = home_in(&repo);
        for args in [&["init", "-q"][..], &["symbolic-ref", "HEAD", "refs/heads/main"]] {
            let init = git.run(&repo, args, &[], None).unwrap();
            assert_eq!(init.code, 0, "{init:?}");
        }
        assert_eq!(self_repo_git(&git, &repo_home).unwrap(), display(&repo));
        assert_eq!(self_repo_coordinates(&git, &repo_home).unwrap(), Some((display(&repo), "main".into())));
        let nested = home_in(&repo.join("inner"));
        match self_repo_git(&git, &nested).unwrap_err() {
            HomeGitError::NotTop { top, .. } => assert_eq!(resolve_lenient(Path::new(&top)).unwrap(), resolve_lenient(&repo).unwrap()),
            other => panic!("{other:?}"),
        }
        let added = git.run(&repo, &["remote", "add", "origin", "git@h:me/a.git"], &[], None).unwrap();
        assert_eq!(added.code, 0, "{added:?}");
        assert_eq!(self_repo_git(&git, &repo_home).unwrap(), "git@h:me/a.git");
        // 연결 작업 폴더와 공용(bare) 저장소의 작업 폴더도 그 폴더가 최상위라 막지 않는다.
        let committed = git.run(&repo, &["-c", "user.name=t", "-c", "user.email=t@x", "commit", "-q", "--allow-empty", "-m", "x"], &[], None).unwrap();
        assert_eq!(committed.code, 0, "{committed:?}");
        let linked = base.join("linked");
        let linked_add = git.run(&repo, &["worktree", "add", "-q", "--detach", &display(&linked)], &[], None).unwrap();
        assert_eq!(linked_add.code, 0, "{linked_add:?}");
        assert_eq!(self_repo_git(&git, &home_in(&linked)).unwrap(), "git@h:me/a.git");
        let shared = base.join(".repos").join("code.git");
        let cloned = git.run(&base, &["clone", "-q", "--bare", &display(&repo), &display(&shared)], &[], None).unwrap();
        assert_eq!(cloned.code, 0, "{cloned:?}");
        let slot = base.join("work").join("code_1");
        let slot_add = git.run(&shared, &["worktree", "add", "-q", &display(&slot), "main"], &[], None).unwrap();
        assert_eq!(slot_add.code, 0, "{slot_add:?}");
        assert_eq!(self_repo_git(&git, &home_in(&slot)).unwrap(), display(&repo));
        assert_eq!(self_repo_coordinates(&git, &home_in(&slot)).unwrap(), Some((display(&repo), "main".into())));
        // Windows: 홈 경로의 대소문자가 달라도 같은 폴더로 풀려 최상위다.
        #[cfg(windows)]
        {
            let lower = crate::paths::home_at(&PathBuf::from(display(&repo).to_lowercase()), None, None).unwrap();
            assert_eq!(self_repo_git(&git, &lower).unwrap(), "git@h:me/a.git");
        }
    }

    /// `test_board_per_repo.py` 의 `test_areas_git_url_resolves_from_areas`, `test_areas_git_url_absent_repo_is_none`,
    /// `test_areas_git_url_no_registry_is_none`, `test_areas_git_url_empty_column_is_none`, `test_areas_git_url_duplicate_rows_first_match` —
    /// 등록 주소, 미등록·파일 없음·빈 칸은 None, 중복 행은 첫 행.
    #[test]
    fn areas_git_url_reads_the_first_registered_row() {
        let d = TempDir::new();
        let home = home_in(d.path());
        assert_eq!(areas_git_url(&home, "service-a").unwrap(), None);
        let af = areas_file(&home).unwrap();
        std::fs::write(
            &af,
            "# Area Registry\n\n| repo | prefix | git | verify | owner |\n|---|---|---|---|---|\n\
             | service-a | PAY | git@h:first/a.git | command: pytest -q | alice |\n\
             | service-a | PAY | git@h:second/a.git | | alice |\n| service-b | B | git@h:me/b.git | | bob |\n| empty | E |  | | c |\n",
        )
        .unwrap();
        assert_eq!(areas_git_url(&home, "service-a").unwrap().as_deref(), Some("git@h:first/a.git"));
        assert_eq!(areas_git_url(&home, "service-b").unwrap().as_deref(), Some("git@h:me/b.git"));
        assert_eq!(areas_git_url(&home, "nope").unwrap(), None);
        assert_eq!(areas_git_url(&home, "empty").unwrap(), None);
    }

    /// `repo_protected_cell` 은 행 없음(None)과 빈 칸(`Some("")`)과 칸 없는 표(`Some("")`)를 가른다.
    #[test]
    fn protected_cell_separates_missing_row_from_empty_cell() {
        let d = TempDir::new();
        let home = home_in(d.path());
        areas_append(&home, &NewAreaRow { protected: "main,rel", ..row("a", "") }).unwrap();
        areas_append(&home, &row("b", "")).unwrap();
        assert_eq!(repo_protected_cell(&home, "a").unwrap().as_deref(), Some("main,rel"));
        assert_eq!(repo_protected_cell(&home, "b").unwrap().as_deref(), Some(""));
        assert_eq!(repo_protected_cell(&home, "c").unwrap(), None);
        std::fs::write(areas_file(&home).unwrap(), "| repo | prefix |\n|---|---|\n| a | A |\n").unwrap();
        assert_eq!(repo_protected_cell(&home, "a").unwrap().as_deref(), Some(""));
    }

    use std::path::PathBuf;

    /// Windows 시험의 TempDir 은 `\\?\` 접두가 붙는다. git 이 주는 최상위와 같은 꼴로 비교하려고 뗀다.
    fn plain(path: &Path) -> PathBuf {
        let text = display(path);
        PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text))
    }

    /// 사용자·시스템 git 설정과 시험 폴더 위의 저장소(슬롯)를 읽지 않는 환경 표.
    fn hermetic_env(dir: &Path) -> crate::env::Env {
        let mut pairs: Vec<(std::ffi::OsString, std::ffi::OsString)> = std::env::vars_os()
            .filter(|(name, _)| {
                let upper = name.to_string_lossy().to_ascii_uppercase();
                !upper.starts_with("GIT_") && !["HOME", "XDG_CONFIG_HOME"].contains(&upper.as_str())
            })
            .collect();
        pairs.push(("HOME".into(), dir.join("no-gitconfig").into_os_string()));
        pairs.push(("GIT_CONFIG_NOSYSTEM".into(), "1".into()));
        pairs.push(("GIT_CEILING_DIRECTORIES".into(), dir.as_os_str().to_os_string()));
        crate::env::Env::from_pairs(pairs)
    }
}
