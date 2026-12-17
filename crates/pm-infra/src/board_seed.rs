//! 새 PM 홈의 git 시작과 공유 board submodule 준비 (Python `app/install_board.py` 의 `git_init`, `setup_board_submodule`,
//! `_cleanup_partial_board`, `_board_setup_git`, R6-05).
//!
//! 차례는 설계 4.1절 차례 8·9 다: `--new` 대상을 `git init` 한 바로 뒤, 출하 파일을 하나도 쓰기 전에 원격을 받아 본다. 그래서 원격
//! 실패(받기 실패, board 가 아님, 뼈대 올리기 실패, submodule 더하기 실패)가 나면 대상에는 `.git`(과 임시 자리 폴더)만 남는다. 엔진은 그
//! 대상 폴더를 지우지 않는다(PM 판단 2, 부르는 쪽이 지우라는 안내 한 줄을 낸다). Python 판은 출하 파일을 다 쓴 뒤 이 일을 한다.
//!
//! 뼈대의 티켓 파일은 부르는 쪽이 주는 출하 바이트다(Python 은 복사·그리기를 마친 `wiki/tickets` 를 옮긴다. 출하 티켓 파일은 치환·
//! 그리기로 바뀌지 않아 바이트가 같다). 임시 받기 자리는 대상 안 `.project_manager/.local/tmp/pm_board_seed_<16진 8자>` 이고 끝나면
//! 지운다. 지우지 못하면 오류다(Python 은 경고 뒤 계속한다). git 은 언제나 `-c protocol.file.allow=always` 를 앞에 붙여 부른다
//! (로컬·`file://` 원격의 submodule 전송).

use crate::fs::{force_rmtree, FsError};
use crate::git::{GitError, GitOutput, GitRunner};
use crate::install_files::{create_new_nofollow, ensure_dest_dir, remove_dest_file, DestError, DestRoot};
use crate::paths::display;
use crate::random::fill_random;
use pm_core::exit::EngineError;
use pm_core::import_rules::{board_areas_scaffold, STATUS_KEEP_FILE};
use pm_core::ticket_rules::STATUS_DIRS;
use pm_pycompat::pyfmt::{py_repr_str, py_strip};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// board submodule 자리(표준 `git submodule add` 는 이름 = 경로).
pub const BOARD_SUBMODULE_PATH: &str = ".project_manager/board";
/// 원격 받기·submodule 더하기의 시간 제한(Python `_BOARD_SETUP_GIT_TIMEOUT_SECONDS`).
pub const BOARD_SETUP_GIT_TIMEOUT: Duration = Duration::from_secs(600);
/// 대상 안 임시 자리 폴더(`raw_output.temp_root` 와 같은 자리).
const TEMP_DIR_REL: &str = ".project_manager/.local/tmp";
const SEED_PREFIX: &str = "pm_board_seed_";
const SEED_RANDOM_BYTES: usize = 4;
const PROTOCOL_ARGS: [&str; 2] = ["-c", "protocol.file.allow=always"];
const SCAFFOLD_COMMIT_MESSAGE: &str = "board scaffold (pm-import --new --board-submodule)";
const TICKETS_DIR: &str = "tickets";
const AREAS_FILE: &str = "areas.md";
const GITATTRIBUTES_FILE: &str = ".gitattributes";
const GITMODULES_FILE: &str = ".gitmodules";
/// 뼈대 파일 권한(umask 적용).
const SCAFFOLD_FILE_MODE: u32 = 0o644;

/// 원격이 새 board 였나(뼈대를 올림), 있는 board 였나(합류).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoardRemote {
    Scaffolded,
    Joined,
}

impl BoardRemote {
    /// 완료 줄의 갈래 글.
    pub fn label(self) -> &'static str {
        match self {
            BoardRemote::Scaffolded => "신규 스캐폴드 커밋+push",
            BoardRemote::Joined => "기존 board 재사용(합류)",
        }
    }
}

/// git 시작·board 준비 실패. `Git`·`Fs`·`Dest` 는 엔진 오류이고 그 밖은 Python 글의 `오류:` 줄이다.
#[derive(Debug)]
pub enum BoardSeedError {
    InitFailed { code: i32 },
    CloneFailed { remote: String, code: i32, output: String },
    NotBoard { remote: String },
    Step { step: String, code: i32, output: String },
    SubmoduleAdd { remote: String, code: i32, output: String, scaffolded: bool },
    Config { code: i32, output: String },
    /// 원격을 건드리는 단계 앞에서 끊김 깃발을 봤다(받기·push·submodule 더하기 전, 임시 받기 자리는 지웠다).
    Interrupted,
    Git(GitError),
    Fs(FsError),
    Dest(DestError),
    Engine(EngineError),
}

impl From<GitError> for BoardSeedError {
    fn from(error: GitError) -> Self {
        BoardSeedError::Git(error)
    }
}

impl From<FsError> for BoardSeedError {
    fn from(error: FsError) -> Self {
        BoardSeedError::Fs(error)
    }
}

impl From<DestError> for BoardSeedError {
    fn from(error: DestError) -> Self {
        BoardSeedError::Dest(error)
    }
}

/// `git init` 실패 글(N6, Python 글 그대로).
pub fn init_failure_line(code: i32) -> String {
    format!("오류: git init 비0 종료({code}) — import 미완(git repo 없이는 board.py init 의 pre-push 훅이 동작하지 않습니다).")
}

impl BoardSeedError {
    /// 거절·실패 줄(표준 오류). 엔진 오류 갈래면 None.
    pub fn refusal_lines(&self) -> Option<Vec<String>> {
        let lines = match self {
            BoardSeedError::InitFailed { code } => vec![init_failure_line(*code)],
            BoardSeedError::CloneFailed { remote, code, output } => vec![format!("오류: board remote clone 실패 (rc={code}) — {remote}\n{output}")],
            BoardSeedError::NotBoard { remote } => vec![format!(
                "오류: --board-remote {} 은 유효한 board repo 가 아닙니다 (tickets/·areas.md 부재). 신규면 *빈* remote 를, 합류면 기존 board remote 를 주세요 (오타·비-board URL 확인).",
                py_repr_str(remote)
            )],
            BoardSeedError::Step { step, code, output } => vec![format!("오류: board 스캐폴드 `git {step}` 실패 (rc={code})\n{output}")],
            BoardSeedError::SubmoduleAdd { remote, code, output, scaffolded } => {
                let mut lines = vec![format!("오류: git submodule add 실패 (rc={code}) — {remote}\n{output}")];
                if *scaffolded {
                    lines.push("  (remote 는 이미 scaffold 됨 — fresh dest 로 재시도 시 기존 board 합류 경로).".to_string());
                }
                lines
            }
            BoardSeedError::Config { code, output } => {
                vec![format!("오류: .gitmodules ignore=all 설정 실패 (rc={code})\n{output}")]
            }
            BoardSeedError::Interrupted | BoardSeedError::Git(_) | BoardSeedError::Fs(_) | BoardSeedError::Dest(_) | BoardSeedError::Engine(_) => {
                return None
            }
        };
        Some(lines)
    }
}

impl From<BoardSeedError> for EngineError {
    fn from(error: BoardSeedError) -> Self {
        match error {
            BoardSeedError::Git(error) => error.into(),
            BoardSeedError::Fs(error) => error.into(),
            BoardSeedError::Dest(error) => error.into(),
            BoardSeedError::Engine(error) => error,
            BoardSeedError::Interrupted => EngineError::new("KeyboardInterrupt", "board submodule 준비 중 끊김"),
            other => EngineError::new("BoardSeedError", other.refusal_lines().unwrap_or_default().join("\n")),
        }
    }
}

/// `git_init(dest_root)` — 새 대상에 `git init <대상>`(작업 폴더도 대상). 0 이 아니면 `InitFailed`(그 코드는 글에만 싣는다).
pub fn git_init(runner: &dyn GitRunner, dest: &Path) -> Result<(), BoardSeedError> {
    let shown = display(dest);
    let output = runner.run(dest, &["init", &shown], &[], None)?;
    if output.code != 0 {
        return Err(BoardSeedError::InitFailed { code: output.code });
    }
    Ok(())
}

/// `_board_setup_git(argv, cwd)` — `-c protocol.file.allow=always` 를 앞에 붙여 부른다. (종료 코드, 표준 출력+오류 앞뒤 공백 뗌).
fn board_git(runner: &dyn GitRunner, cwd: &Path, args: &[&str]) -> Result<(i32, String), GitError> {
    let argv: Vec<&str> = PROTOCOL_ARGS.iter().copied().chain(args.iter().copied()).collect();
    let GitOutput { code, stdout, stderr } = runner.run(cwd, &argv, &[], Some(BOARD_SETUP_GIT_TIMEOUT))?;
    Ok((code, py_strip(&format!("{stdout}{stderr}")).to_string()))
}

/// 임시 받기 자리 이름(`pm_board_seed_<16진 8자>`).
fn seed_name() -> Result<String, EngineError> {
    let mut bytes = [0u8; SEED_RANDOM_BYTES];
    fill_random(&mut bytes)?;
    Ok(format!("{SEED_PREFIX}{}", bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>()))
}

/// 받은 빈 원격에 뼈대를 새로 만든다(성분마다 링크를 거절하며 새 파일로). 상태 폴더 빈 표시 파일은 없을 때만 만든다.
fn write_scaffold(clone: &Path, tickets: &[(String, &[u8])]) -> Result<(), BoardSeedError> {
    let create = |rel: &str, bytes: &[u8], may_exist: bool| -> Result<(), BoardSeedError> {
        match create_new_nofollow(clone, Path::new(rel), SCAFFOLD_FILE_MODE, true)? {
            Some(mut file) => file.write_all(bytes).map_err(|error| BoardSeedError::Fs(FsError::io(error, &clone.join(rel)))),
            None if may_exist => Ok(()),
            None => Err(BoardSeedError::Dest(DestError::Unsafe(format!("board 뼈대 자리에 이미 파일이 있습니다: {rel}")))),
        }
    };
    for (rel, bytes) in tickets {
        create(&format!("{TICKETS_DIR}/{rel}"), bytes, false)?;
    }
    for status in STATUS_DIRS {
        create(&format!("{TICKETS_DIR}/{status}/{STATUS_KEEP_FILE}"), b"", true)?;
    }
    create(AREAS_FILE, board_areas_scaffold().as_bytes(), false)?;
    create(GITATTRIBUTES_FILE, pm_core::board_git_rules::gitattributes_block().as_bytes(), false)
}

/// 원격을 임시 자리에 받아 새 board 면 뼈대를 올리고, 있는 board 면 모양을 본다. 임시 자리는 어떤 끝에서든 지운다.
fn prepare_remote(
    runner: &dyn GitRunner,
    dest: &DestRoot,
    remote: &str,
    tickets: &[(String, &[u8])],
    interrupted: &dyn Fn() -> bool,
) -> Result<BoardRemote, BoardSeedError> {
    ensure_dest_dir(dest, TEMP_DIR_REL)?;
    let mut clone: PathBuf = dest.path().to_path_buf();
    clone.extend(TEMP_DIR_REL.split('/'));
    clone.push(seed_name().map_err(BoardSeedError::Engine)?);
    let result = clone_and_seed(runner, dest.path(), &clone, remote, tickets, interrupted);
    match (result, remove_clone(&clone)) {
        (Ok(kind), Ok(())) => Ok(kind),
        (Err(error), _) | (Ok(_), Err(error)) => Err(error),
    }
}

/// 받은 자리가 있으면 지운다(읽기 전용 git 객체 포함).
fn remove_clone(clone: &Path) -> Result<(), BoardSeedError> {
    match std::fs::symlink_metadata(clone) {
        Ok(_) => force_rmtree(clone).map_err(BoardSeedError::Fs),
        Err(error) if crate::fs::is_absent(&error) => Ok(()),
        Err(error) => Err(BoardSeedError::Fs(FsError::io(error, clone))),
    }
}

/// 끊김 깃발 확인 — 섰으면 `Interrupted`.
fn check(interrupted: &dyn Fn() -> bool) -> Result<(), BoardSeedError> {
    if interrupted() {
        return Err(BoardSeedError::Interrupted);
    }
    Ok(())
}

fn clone_and_seed(
    runner: &dyn GitRunner,
    dest: &Path,
    clone: &Path,
    remote: &str,
    tickets: &[(String, &[u8])],
    interrupted: &dyn Fn() -> bool,
) -> Result<BoardRemote, BoardSeedError> {
    check(interrupted)?;
    let (code, output) = board_git(runner, dest, &["clone", remote, &display(clone)])?;
    if code != 0 {
        return Err(BoardSeedError::CloneFailed { remote: remote.to_string(), code, output });
    }
    let (head, _) = board_git(runner, clone, &["rev-parse", "--verify", "HEAD"])?;
    if head == 0 {
        // 내용 있는 원격(합류) — 실제 board 인가(tickets/·areas.md).
        let is_board = crate::fs::is_dir(&clone.join(TICKETS_DIR))? && std::fs::symlink_metadata(clone.join(AREAS_FILE)).is_ok();
        if !is_board {
            return Err(BoardSeedError::NotBoard { remote: remote.to_string() });
        }
        return Ok(BoardRemote::Joined);
    }
    write_scaffold(clone, tickets)?;
    for step in [&["add", "-A"][..], &["commit", "-m", SCAFFOLD_COMMIT_MESSAGE], &["push", "origin", "HEAD"]] {
        if step[0] == "push" {
            check(interrupted)?;
        }
        let (code, output) = board_git(runner, clone, step)?;
        if code != 0 {
            return Err(BoardSeedError::Step { step: step[0].to_string(), code, output });
        }
    }
    Ok(BoardRemote::Scaffolded)
}

/// `_cleanup_partial_board` — submodule 더하기 실패 뒤 이번 실행이 만든 board 자리·`.git/modules` 캐시·`.gitmodules` 를 지운다. git 이
/// 0 이 아니어도(더하기가 중간에 멈춘 자리) 지우기를 끝까지 하고, 지우지 못하면 오류다.
fn cleanup_partial_board(runner: &dyn GitRunner, dest: &DestRoot) -> Result<(), BoardSeedError> {
    let root = dest.path();
    board_git(runner, root, &["rm", "-f", "--cached", BOARD_SUBMODULE_PATH])?;
    board_git(runner, root, &["submodule", "deinit", "-f", BOARD_SUBMODULE_PATH])?;
    let place = |parts: &[&str]| -> PathBuf {
        let mut path = root.to_path_buf();
        path.extend(parts.iter().flat_map(|part| part.split('/')));
        path
    };
    for leftover in [place(&[BOARD_SUBMODULE_PATH]), place(&[".git", "modules", BOARD_SUBMODULE_PATH])] {
        remove_clone(&leftover)?;
    }
    match remove_dest_file(dest, GITMODULES_FILE) {
        Ok(()) => Ok(()),
        Err(error) if error.is_absent() => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// `setup_board_submodule(dest_root, remote_url)` — 원격 받기(빈 원격이면 뼈대 올리기, 있으면 board 인지 확인) → `git submodule add
/// <원격> .project_manager/board` → `.gitmodules` 에 `ignore = all`. 더하기 실패면 부분 board 를 지운 뒤 그 실패를 돌려준다. 원격을
/// 건드리는 단계(받기·push·submodule 더하기) 앞마다 `interrupted` 를 보고 섰으면 `Interrupted` 다(R6-05 F-004).
pub fn setup_board_submodule(
    runner: &dyn GitRunner,
    dest: &DestRoot,
    remote: &str,
    tickets: &[(String, &[u8])],
    interrupted: &dyn Fn() -> bool,
) -> Result<BoardRemote, BoardSeedError> {
    let kind = prepare_remote(runner, dest, remote, tickets, interrupted)?;
    check(interrupted)?;
    let root = dest.path();
    let (code, output) = board_git(runner, root, &["submodule", "add", remote, BOARD_SUBMODULE_PATH])?;
    if code != 0 {
        cleanup_partial_board(runner, dest)?;
        return Err(BoardSeedError::SubmoduleAdd { remote: remote.to_string(), code, output, scaffolded: kind == BoardRemote::Scaffolded });
    }
    let gitmodules = display(&root.join(GITMODULES_FILE));
    let key = format!("submodule.{BOARD_SUBMODULE_PATH}.ignore");
    let (code, output) = board_git(runner, root, &["config", "-f", &gitmodules, &key, "all"])?;
    if code != 0 {
        return Err(BoardSeedError::Config { code, output });
    }
    Ok(kind)
}

/// 완료 줄(Python 글 그대로).
pub fn setup_done_line(remote: &str, kind: BoardRemote) -> String {
    format!("✓ board submodule 셋업: {BOARD_SUBMODULE_PATH} (remote={remote} · {} · ignore=all)", kind.label())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board_git::testhome::{hermetic_env, sh, PlainDir};
    use crate::git::scripted::{ok, Intercept};
    use crate::git::RealGit;

    const TICKETS: [(&str, &[u8]); 2] = [("README.md", b"# tickets\n"), ("open/.gitkeep", b"")];

    fn tickets() -> Vec<(String, &'static [u8])> {
        TICKETS.iter().map(|(rel, bytes)| (rel.to_string(), *bytes)).collect()
    }

    fn new_home(dir: &Path, env: &crate::env::Env) -> PathBuf {
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        git_init(&RealGit::new(env).unwrap(), &home).unwrap();
        home
    }

    fn bare(dir: &Path, env: &crate::env::Env, name: &str) -> PathBuf {
        let remote = dir.join(name);
        sh(env, dir, &["init", "-q", "--bare", &display(&remote)]);
        remote
    }

    fn leftovers(home: &Path) -> Vec<String> {
        let tmp = home.join(".project_manager").join(".local").join("tmp");
        let mut found: Vec<String> = std::fs::read_dir(&tmp).map(|entries| entries.flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
        let modules = home.join(".git").join("modules").join(".project_manager").join("board");
        for extra in [home.join(".project_manager").join("board"), modules, home.join(GITMODULES_FILE)] {
            if extra.exists() {
                found.push(display(&extra));
            }
        }
        found
    }

    /// 빈 원격은 뼈대(티켓 파일, 상태 폴더 다섯의 빈 표시 파일, areas.md, .gitattributes)를 올린 뒤 submodule 로 더하고, 그 board 를
    /// 받은 두 번째 홈은 합류한다. 임시 자리는 남지 않는다(Python `test_empty_remote_scaffolds_and_configures`,
    /// `test_existing_remote_reused_not_reinitialized` 의 board 몫).
    #[test]
    fn empty_remote_scaffolds_and_board_remote_joins() {
        let dir = PlainDir::new();
        let env = hermetic_env(dir.path());
        let git = RealGit::new(&env).unwrap();
        let remote = bare(dir.path(), &env, "board.git");
        let home = new_home(dir.path(), &env);
        let root = DestRoot::pin(&home).unwrap();
        assert_eq!(setup_board_submodule(&git, &root, &display(&remote), &tickets(), &|| false).unwrap(), BoardRemote::Scaffolded);
        let board = home.join(".project_manager").join("board");
        assert_eq!(std::fs::read_to_string(board.join("tickets").join("README.md")).unwrap(), "# tickets\n");
        for status in STATUS_DIRS {
            assert!(board.join("tickets").join(status).join(STATUS_KEEP_FILE).is_file(), "{status}");
        }
        assert_eq!(std::fs::read_to_string(board.join(AREAS_FILE)).unwrap(), board_areas_scaffold());
        assert_eq!(std::fs::read_to_string(board.join(GITATTRIBUTES_FILE)).unwrap(), pm_core::board_git_rules::gitattributes_block());
        assert!(std::fs::read_to_string(home.join(GITMODULES_FILE)).unwrap().contains("\tignore = all\n"));
        assert_eq!(leftovers(&home).iter().filter(|name| name.starts_with(SEED_PREFIX)).count(), 0);

        let second = dir.path().join("second");
        std::fs::create_dir_all(&second).unwrap();
        git_init(&git, &second).unwrap();
        let second_root = DestRoot::pin(&second).unwrap();
        assert_eq!(setup_board_submodule(&git, &second_root, &display(&remote), &tickets(), &|| false).unwrap(), BoardRemote::Joined);
        assert_eq!(setup_done_line("R", BoardRemote::Joined), "✓ board submodule 셋업: .project_manager/board (remote=R · 기존 board 재사용(합류) · ignore=all)");
    }

    /// board 가 아닌 원격·없는 원격은 받기 단계에서 멈추고 임시 자리를 지운다(대상에는 `.git` 과 빈 임시 폴더만).
    #[test]
    fn non_board_and_missing_remotes_stop_before_anything_is_added() {
        let dir = PlainDir::new();
        let env = hermetic_env(dir.path());
        let git = RealGit::new(&env).unwrap();
        let other = dir.path().join("other");
        std::fs::create_dir_all(&other).unwrap();
        sh(&env, &other, &["init", "-q"]);
        std::fs::write(other.join("x.txt"), "x").unwrap();
        sh(&env, &other, &["add", "-A"]);
        sh(&env, &other, &["commit", "-q", "-m", "x"]);
        let home = new_home(dir.path(), &env);
        let root = DestRoot::pin(&home).unwrap();
        let error = setup_board_submodule(&git, &root, &display(&other), &tickets(), &|| false).unwrap_err();
        assert!(matches!(&error, BoardSeedError::NotBoard { .. }), "{error:?}");
        assert!(error.refusal_lines().unwrap()[0].contains("은 유효한 board repo 가 아닙니다 (tickets/·areas.md 부재)"));
        let missing = display(&dir.path().join("no-such.git"));
        let error = setup_board_submodule(&git, &root, &missing, &tickets(), &|| false).unwrap_err();
        let BoardSeedError::CloneFailed { code, .. } = &error else { panic!("{error:?}") };
        assert_ne!(*code, 0);
        assert!(error.refusal_lines().unwrap()[0].starts_with(&format!("오류: board remote clone 실패 (rc={code}) — {missing}\n")));
        assert_eq!(leftovers(&home), Vec::<String>::new());
    }

    /// 끊김 깃발은 원격을 건드리는 단계(받기·push·submodule 더하기) 앞마다 본다 — 처음부터 서 있으면 받기도 하지 않고, 받은 뒤 서면
    /// push 전에 멈춰 원격에 커밋이 없다. 어느 쪽이든 임시 받기 자리는 지우고 `.gitmodules`·board 자리를 만들지 않는다(R6-05 F-004).
    #[test]
    fn interrupt_stops_before_each_remote_step() {
        let dir = PlainDir::new();
        let env = hermetic_env(dir.path());
        let git = RealGit::new(&env).unwrap();
        let remote = bare(dir.path(), &env, "board.git");
        for flip_after in [0usize, 1, 2] {
            let home = dir.path().join(format!("home-{flip_after}"));
            std::fs::create_dir_all(&home).unwrap();
            git_init(&git, &home).unwrap();
            let root = DestRoot::pin(&home).unwrap();
            let calls = std::cell::Cell::new(0usize);
            let interrupted = || {
                calls.set(calls.get() + 1);
                calls.get() > flip_after
            };
            let error = setup_board_submodule(&git, &root, &display(&remote), &tickets(), &interrupted).unwrap_err();
            assert!(matches!(error, BoardSeedError::Interrupted), "{flip_after}: {error:?}");
            assert!(error.refusal_lines().is_none());
            let head = RealGit::new(&env).unwrap().run(&remote, &["rev-parse", "--verify", "HEAD"], &[], None).unwrap();
            if flip_after < 2 {
                assert_ne!(head.code, 0, "{flip_after}: push 앞에서 멈추지 않았다");
            }
            assert!(!home.join(GITMODULES_FILE).exists() && !home.join(".project_manager").join("board").exists(), "{flip_after}");
            assert_eq!(leftovers(&home).iter().filter(|name| name.contains(SEED_PREFIX)).count(), 0, "{flip_after}");
        }
    }

    /// AT-005: `submodule add` 만 실패하는 시험용 실행기 — 부분 board 폴더·`.git/modules`·`.gitmodules` 가 남지 않고, 뼈대를 올린 원격이면
    /// 다음 시도가 합류 경로라는 줄을 더한다(Python `test_submodule_add_failure_cleans_partial_board`).
    #[test]
    fn submodule_add_failure_cleans_partial_board() {
        let dir = PlainDir::new();
        let env = hermetic_env(dir.path());
        let real = RealGit::new(&env).unwrap();
        let remote = bare(dir.path(), &env, "board.git");
        let home = new_home(dir.path(), &env);
        let root = DestRoot::pin(&home).unwrap();
        // 진짜로 반쯤 더한 뒤 실패한 꼴: 실제 더하기를 돌리고 128 을 돌려준다.
        let failing = Intercept::new(&real).on(&["-c", "protocol.file.allow=always", "submodule", "add"], |inner, cwd, args| {
            inner.run(cwd, args, &[], None)?;
            ok(128, "", "fatal: 시험이 만든 실패")
        });
        let error = setup_board_submodule(&failing, &root, &display(&remote), &tickets(), &|| false).unwrap_err();
        let lines = error.refusal_lines().unwrap();
        assert!(lines[0].starts_with(&format!("오류: git submodule add 실패 (rc=128) — {}\nfatal: 시험이 만든 실패", display(&remote))), "{lines:?}");
        assert_eq!(lines[1], "  (remote 는 이미 scaffold 됨 — fresh dest 로 재시도 시 기존 board 합류 경로).");
        assert_eq!(leftovers(&home), Vec::<String>::new());
        assert_eq!(failing.count_prefix(&["-c", "protocol.file.allow=always", "submodule", "deinit"]), 1);
    }

    /// `git init` 의 0 아닌 코드는 글에만 싣는다(N6, 종료 코드는 부르는 쪽이 1 로 정한다).
    #[test]
    fn init_failure_keeps_the_code_in_the_text() {
        let git = crate::git::scripted::ScriptedGit::new().answer(&["init", "/nowhere/x"], || ok(128, "", "fatal"));
        let error = git_init(&git, Path::new("/nowhere/x")).unwrap_err();
        assert_eq!(
            error.refusal_lines().unwrap(),
            ["오류: git init 비0 종료(128) — import 미완(git repo 없이는 board.py init 의 pre-push 훅이 동작하지 않습니다)."]
        );
    }
}
