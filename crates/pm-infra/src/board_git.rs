//! board 저장소 git 상태와 조회 (Python `infra/board_git.py`).
//!
//! 실패 처리: git 띄우기 실패와 조회의 시간 초과는 엔진 오류다. 종료 코드는 뜻이 정해진 값만 판정하고(`symbolic-ref -q` 의
//! 1, `config` 의 1, `rev-parse HEAD` 실패, `ls-tree`·`rev-list` 실패, 네트워크 명령의 실패) 그 밖은
//! `CalledProcessError` 엔진 오류다. 받기(`fetch`)와 `ls-remote` 의 시간 초과는 닿지 않음이다. 있음 확인은
//! `NotFound`·`NotADirectory` 만 없음으로 본다. board git 호출에 표시 언어(`LC_ALL`)를 정하지 않는다.

use crate::env::Env;
use crate::fs::{is_absent, FsError};
use crate::git::{called_process_error, which, GitError, GitOutput, GitRunner, BOARD_GIT_TIMEOUT};
use crate::paths::display;
use pm_core::board_git_rules::ticket_status_in_tree;
use pm_core::exit::EngineError;
use pm_core::git_freshness::{behind_warning, format_freshness, parse_git_ahead_behind, Scope};
use pm_core::home::Home;
use pm_pycompat::pyfmt::{py_int, py_repr_str, py_splitlines, py_strip};
use std::path::Path;
use std::time::{Duration, SystemTime};

pub const FRESHNESS_FETCH_TTL: Duration = Duration::from_secs(60);
pub const FRESHNESS_FETCH_TIMEOUT: Duration = Duration::from_secs(5);
/// upstream 두 키와 원격 있음을 한 번에 읽는 설정 꼴(B1).
pub const UPSTREAM_CONFIG_PATTERN: &str = r"^(branch|remote)\.";
/// `symbolic-ref -q HEAD` 의 종료 코드 — 0 은 브랜치, 1 은 detached.
const SYMBOLIC_REF_ATTACHED: i32 = 0;
const SYMBOLIC_REF_DETACHED: i32 = 1;
/// `config` 의 종료 코드 1 — 맞는 키 없음.
const CONFIG_KEY_MISSING: i32 = 1;
/// rebase 진행 표지 경로(B2).
const REBASE_STATE_DIRS: [&str; 2] = ["rebase-merge", "rebase-apply"];

fn board_git(runner: &dyn GitRunner, home: &Home, args: &[&str], timeout: Duration) -> Result<GitOutput, GitError> {
    runner.run(&home.board_root, args, &[], Some(timeout))
}

/// 조회 한 번 — 실행 실패와 시간 초과는 엔진 오류.
fn query(runner: &dyn GitRunner, home: &Home, args: &[&str]) -> Result<GitOutput, EngineError> {
    Ok(board_git(runner, home, args, BOARD_GIT_TIMEOUT)?)
}

/// 종료 코드 0 만 받는 조회.
fn query_ok(runner: &dyn GitRunner, home: &Home, args: &[&str]) -> Result<String, EngineError> {
    let output = query(runner, home, args)?;
    if output.code != 0 {
        return Err(called_process_error(&home.board_root, args, &output));
    }
    Ok(output.stdout)
}

/// 링크를 따라가는 있음 확인. 없음은 `NotFound`·`NotADirectory` 뿐이고 그 밖의 OS 오류는 `FsError`.
pub(crate) fn path_exists(path: &Path) -> Result<bool, FsError> {
    match std::fs::metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if is_absent(&error) => Ok(false),
        Err(error) => Err(FsError::io(error, path)),
    }
}

// ── board submodule (R3-06 `board init`) ────────────────────────────────

/// board submodule 의 홈 상대 자리(`.gitmodules` 의 path 값).
const BOARD_SUBMODULE_PATH: &str = ".project_manager/board";
const GITMODULES_FILE: &str = ".gitmodules";
const SUBMODULE_PATH_PATTERN: &str = r"^submodule\..*\.path$";
const SUBMODULE_KEY_PREFIX: &str = "submodule.";
const SUBMODULE_PATH_SUFFIX: &str = ".path";
/// `git config --get-regexp`·`-f` 의 "맞는 키 없음" 종료 코드.
const CONFIG_NO_MATCH_RC: i32 = 1;
/// 분리한 board 에 두는 홈 설정 값.
const SUBMODULE_IGNORE_ALL: &str = "all";

/// `_board_submodule_name(home)` — `.gitmodules` 에서 path 가 `.project_manager/board` 인 submodule 이름. `.gitmodules` 가 없거나 맞는
/// 키가 없으면(종료 코드 1) None, 그 밖의 종료 코드는 엔진 오류다(Python 은 None, R3-06 설계 D8).
pub fn board_submodule_name(runner: &dyn GitRunner, home: &Home) -> Result<Option<String>, EngineError> {
    let gitmodules = home.root.join(GITMODULES_FILE);
    if !path_exists(&gitmodules)? {
        return Ok(None);
    }
    let file = display(&gitmodules);
    let args = ["config", "-f", file.as_str(), "--get-regexp", SUBMODULE_PATH_PATTERN];
    let output = runner.run(&home.root, &args, &[], None)?;
    match output.code {
        0 => {}
        CONFIG_NO_MATCH_RC => return Ok(None),
        _ => return Err(called_process_error(&home.root, &args, &output)),
    }
    for line in py_splitlines(&output.stdout, false) {
        let (key, value) = line.split_once(' ').unwrap_or((line, ""));
        if py_strip(value) != BOARD_SUBMODULE_PATH {
            continue;
        }
        if let Some(name) = key.strip_prefix(SUBMODULE_KEY_PREFIX).and_then(|rest| rest.strip_suffix(SUBMODULE_PATH_SUFFIX)) {
            return Ok(Some(name.to_string()));
        }
    }
    Ok(None)
}

/// `_configure_board_submodule(home)` — board 가 submodule 로 분리된 홈(`.project_manager/board/.git` 있음)이면 홈 설정에
/// `submodule.<이름>.ignore all` 을 쓰고 참. 분리하지 않았거나 등록 이름이 없으면 거짓. `git config` 실패는 엔진 오류다(Python 은
/// 거짓으로 넘긴다, D8).
pub fn configure_board_submodule(runner: &dyn GitRunner, home: &Home) -> Result<bool, EngineError> {
    let board_git = BOARD_SUBMODULE_PATH.split('/').fold(home.root.clone(), |path, part| path.join(part)).join(".git");
    if !path_exists(&board_git)? {
        return Ok(false);
    }
    let Some(name) = board_submodule_name(runner, home)? else { return Ok(false) };
    let key = format!("{SUBMODULE_KEY_PREFIX}{name}.ignore");
    let args = ["config", key.as_str(), SUBMODULE_IGNORE_ALL];
    let output = runner.run(&home.root, &args, &[], None)?;
    if output.code != 0 {
        return Err(called_process_error(&home.root, &args, &output));
    }
    Ok(true)
}

/// `_board_git_enabled` — git 바이너리 + `board_root/.git`.
pub fn enabled(home: &Home, env: &Env) -> Result<bool, EngineError> {
    Ok(which("git", env)?.is_some() && path_exists(&home.board_root.join(".git"))?)
}

// ── HEAD·브랜치·설정 ─────────────────────────────────────────────────────

fn head_from(output: &GitOutput) -> Option<String> {
    (output.code == 0).then(|| py_strip(&output.stdout).to_string())
}

/// `_board_git_head` — 실패는 HEAD 없음(None).
pub fn head(runner: &dyn GitRunner, home: &Home) -> Result<Option<String>, EngineError> {
    Ok(head_from(&query(runner, home, &["rev-parse", "HEAD"])?))
}

/// `_board_git_head_detached` — `symbolic-ref -q HEAD` 의 0 은 거짓, 1 은 참, 그 밖은 엔진 오류.
pub fn head_detached(runner: &dyn GitRunner, home: &Home) -> Result<bool, EngineError> {
    let args = ["symbolic-ref", "-q", "HEAD"];
    let output = query(runner, home, &args)?;
    match output.code {
        SYMBOLIC_REF_ATTACHED => Ok(false),
        SYMBOLIC_REF_DETACHED => Ok(true),
        _ => Err(called_process_error(&home.board_root, &args, &output)),
    }
}

/// 현재 브랜치 이름(`rev-parse --abbrev-ref HEAD`). 종료 코드 실패·빈 값·`HEAD`(detached)는 None.
pub fn head_branch(runner: &dyn GitRunner, home: &Home) -> Result<Option<String>, EngineError> {
    let output = query(runner, home, &["rev-parse", "--abbrev-ref", "HEAD"])?;
    if output.code != 0 {
        return Ok(None);
    }
    let branch = py_strip(&output.stdout);
    Ok((!branch.is_empty() && branch != "HEAD").then(|| branch.to_string()))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Upstream {
    pub remote: String,
    pub branch: String,
    pub merge_ref: String,
}

impl Upstream {
    pub fn tracking(&self) -> String {
        let short = self.merge_ref.strip_prefix("refs/heads/").unwrap_or(&self.merge_ref);
        format!("refs/remotes/{}/{}", self.remote, short)
    }
}

/// board git 설정 가운데 `branch.*`·`remote.*` 키(B1, `config --get-regexp -z` 한 번).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BoardGitConfig {
    /// (키, 값) — 나온 순서. 값 없는 키는 빈 값이다.
    entries: Vec<(String, String)>,
}

impl BoardGitConfig {
    /// 종료 코드 1 은 키 없음, 0·1 밖은 엔진 오류.
    pub fn read(runner: &dyn GitRunner, root: &Path) -> Result<BoardGitConfig, EngineError> {
        let args = ["config", "--get-regexp", "-z", UPSTREAM_CONFIG_PATTERN];
        let output = runner.run(root, &args, &[], Some(BOARD_GIT_TIMEOUT))?;
        match output.code {
            0 => Ok(BoardGitConfig::parse(&output.stdout)),
            CONFIG_KEY_MISSING => Ok(BoardGitConfig::default()),
            _ => Err(called_process_error(root, &args, &output)),
        }
    }

    /// NUL 항목을 첫 줄바꿈에서 키와 값으로 가른다.
    fn parse(stdout: &str) -> BoardGitConfig {
        let entries = stdout
            .split('\0')
            .filter(|entry| !entry.is_empty())
            .map(|entry| {
                let (key, value) = entry.split_once('\n').unwrap_or((entry, ""));
                (key.to_string(), value.to_string())
            })
            .collect();
        BoardGitConfig { entries }
    }

    /// 같은 키가 여럿이면 마지막 값(`config --get` 과 같다).
    fn last(&self, key: &str) -> Option<&str> {
        self.entries.iter().rev().find(|(name, _)| name == key).map(|(_, value)| value.as_str())
    }

    /// `branch.<브랜치>.remote`·`.merge` — 하나라도 없거나 빈 값이면 None.
    pub fn upstream(&self, branch: &str) -> Option<Upstream> {
        let remote = py_strip(self.last(&format!("branch.{branch}.remote"))?);
        let merge_ref = py_strip(self.last(&format!("branch.{branch}.merge"))?);
        if remote.is_empty() || merge_ref.is_empty() {
            return None;
        }
        Some(Upstream { remote: remote.into(), branch: branch.into(), merge_ref: merge_ref.into() })
    }

    /// 올릴 곳이 정해진 브랜치 모두(이름 순).
    pub fn upstreams(&self) -> Vec<Upstream> {
        let names: std::collections::BTreeSet<&str> =
            self.entries.iter().filter_map(|(key, _)| key.strip_prefix("branch.")?.strip_suffix(".merge")).collect();
        names.into_iter().filter_map(|branch| self.upstream(branch)).collect()
    }

    /// `remote.<이름>.url` 이 있는 첫 원격의 이름(`pushurl` 만 있는 원격, `remote.pushdefault` 는 원격이 아니다).
    pub fn first_remote(&self) -> Option<&str> {
        self.entries.iter().find_map(|(key, _)| key.strip_prefix("remote.")?.strip_suffix(".url").filter(|name| !name.is_empty()))
    }
}

/// `_board_git_upstream` — 브랜치와 설정을 읽는다(네트워크 0).
pub fn upstream(runner: &dyn GitRunner, home: &Home) -> Result<Option<Upstream>, EngineError> {
    let Some(branch) = head_branch(runner, home)? else { return Ok(None) };
    Ok(BoardGitConfig::read(runner, &home.board_root)?.upstream(&branch))
}

// ── 작업 트리 상태 ───────────────────────────────────────────────────────

/// `_board_git_status_porcelain` — 실패는 엔진 오류.
pub fn status_porcelain(runner: &dyn GitRunner, home: &Home) -> Result<String, EngineError> {
    query_ok(runner, home, &["status", "--porcelain"])
}

/// `_board_git_rebase_in_progress` — `rev-parse --git-path` 두 경로를 한 번에 읽어(B2) 있음을 본다.
pub fn rebase_in_progress(runner: &dyn GitRunner, root: &Path) -> Result<bool, EngineError> {
    let args = ["rev-parse", "--git-path", REBASE_STATE_DIRS[0], "--git-path", REBASE_STATE_DIRS[1]];
    let output = runner.run(root, &args, &[], Some(BOARD_GIT_TIMEOUT))?;
    if output.code != 0 {
        return Err(called_process_error(root, &args, &output));
    }
    let out = output.stdout;
    for raw in out.lines() {
        let raw = py_strip(raw);
        if !raw.is_empty() && path_exists(&root.join(raw))? {
            return Ok(true);
        }
    }
    Ok(false)
}

// ── 원격 ─────────────────────────────────────────────────────────────────

/// 네트워크 명령 결과 — 끝났거나 시간 초과(결과 미상).
#[derive(Debug)]
pub enum Net {
    Done(GitOutput),
    TimedOut(GitError),
}

fn net(runner: &dyn GitRunner, home: &Home, args: &[&str], timeout: Duration) -> Result<Net, EngineError> {
    match board_git(runner, home, args, timeout) {
        Ok(output) => Ok(Net::Done(output)),
        Err(error @ GitError::Timeout { .. }) => Ok(Net::TimedOut(error)),
        Err(error) => Err(error.into()),
    }
}

/// `_board_git_fetch` — 성공이면 참. 시간 초과·종료 코드 실패는 닿지 않음(거짓).
pub fn fetch(runner: &dyn GitRunner, home: &Home, remote: &str) -> Result<bool, EngineError> {
    Ok(matches!(net(runner, home, &["fetch", remote], BOARD_GIT_TIMEOUT)?, Net::Done(output) if output.code == 0))
}

/// `_board_git_remote_ticket_status` — 원격-추적 트리에서 그 티켓의 상태 폴더. 추적 ref 가 없으면(종료 코드 실패) None.
pub fn remote_ticket_status(
    runner: &dyn GitRunner,
    home: &Home,
    tracking: &str,
    ticket_id: &str,
) -> Result<Option<String>, EngineError> {
    let output = query(runner, home, &["ls-tree", "-r", "-z", "--name-only", tracking, "--", "tickets/"])?;
    if output.code != 0 {
        return Ok(None);
    }
    Ok(output.stdout.split('\0').find_map(|entry| ticket_status_in_tree(entry, ticket_id)).map(str::to_string))
}

/// `_board_git_behind` — `HEAD..<tracking>` 커밋 수. 추적 ref 가 없으면 None, 정수가 아니면 엔진 오류.
pub fn behind(runner: &dyn GitRunner, home: &Home, tracking: &str) -> Result<Option<i64>, EngineError> {
    let output = query(runner, home, &["rev-list", "--count", &format!("HEAD..{tracking}")])?;
    if output.code != 0 {
        return Ok(None);
    }
    let text = py_strip(&output.stdout);
    match py_int(text) {
        Some(count) => Ok(Some(count)),
        None => Err(EngineError::new("값 오류", format!("정수가 아니다: {}", py_repr_str(text)))),
    }
}

// ── 받기 줄 ──────────────────────────────────────────────────────────────

/// `_board_fetch_head_fresh` — FETCH_HEAD 수정 시각이 ttl 안이면 참. 경로를 못 구하거나 파일이 없으면 거짓.
pub fn fetch_head_fresh(runner: &dyn GitRunner, home: &Home, ttl: Duration) -> Result<bool, EngineError> {
    let output = query(runner, home, &["rev-parse", "--git-path", "FETCH_HEAD"])?;
    let raw = py_strip(&output.stdout);
    if output.code != 0 || raw.is_empty() {
        return Ok(false);
    }
    let path = home.board_root.join(raw);
    let modified = match path.metadata().and_then(|metadata| metadata.modified()) {
        Ok(modified) => modified,
        Err(error) if is_absent(&error) => return Ok(false),
        Err(error) => return Err(FsError::io(error, &path).into()),
    };
    Ok(match SystemTime::now().duration_since(modified) {
        Ok(age) => age < ttl,
        Err(_) => true, // 미래 시각: 나이가 음수라 ttl 안이다.
    })
}

/// `_board_git_freshness` — (stderr 한 줄, 원격-추적 상태 검증 여부).
pub fn freshness(runner: &dyn GitRunner, home: &Home, env: &Env) -> Result<(Option<String>, bool), EngineError> {
    if !enabled(home, env)? {
        return Ok((None, false));
    }
    let fetched = fetch_head_fresh(runner, home, FRESHNESS_FETCH_TTL)?
        || matches!(net(runner, home, &["fetch", "origin"], FRESHNESS_FETCH_TIMEOUT)?, Net::Done(output) if output.code == 0);
    let detached = head_detached(runner, home)?;
    let (mut ahead, mut behind_n) = (None, None);
    let ab = query(runner, home, &["rev-list", "--left-right", "--count", "HEAD...@{u}"])?;
    if ab.code == 0 {
        let Some((a, b)) = parse_git_ahead_behind(&ab.stdout) else {
            return Err(EngineError::new(
                "값 오류",
                format!("rev-list --left-right --count 출력을 해석하지 못했다: {}", py_repr_str(&ab.stdout)),
            ));
        };
        ahead = Some(a);
        behind_n = Some(b);
    }
    let mut scope = Scope { fetched, detached, dirty: None, ahead, behind: behind_n, note: None };
    if behind_n.is_some_and(|b| b > 0) {
        scope.dirty = Some(!py_strip(&status_porcelain(runner, home)?).is_empty());
        scope.note = Some(behind_warning(&scope));
    }
    Ok((Some(format!("board-git: {}", format_freshness(&scope))), fetched))
}

#[cfg(test)]
pub(crate) mod testhome {
    //! 시험용 실제 git 홈 — 격리한 git 설정, 작업 폴더 안 bare 원격, board git 을 clone 한 최소 홈.
    use super::*;
    use crate::git::RealGit;
    use crate::paths::display;
    use crate::paths::home_at;
    use crate::out::{Encoding, Sink};
    use crate::tempdir::TempDir;
    use crate::out::Out;
    use std::path::PathBuf;
    use std::cell::RefCell;
    use std::ffi::OsString;
    use std::rc::Rc;

    /// 메모리 쓰기 대상(표준 오류 받기).
    #[derive(Clone, Default)]
    pub struct Memory(Rc<RefCell<Vec<u8>>>);

    impl std::io::Write for Memory {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Memory {
        pub fn text(&self) -> String {
            String::from_utf8(self.0.borrow().clone()).unwrap()
        }
    }

    /// 표준 출력은 버리고 표준 오류를 받는 출력기.
    pub fn captured() -> (Out, Memory) {
        let memory = Memory::default();
        let sink = |writer: Box<dyn std::io::Write>| Sink { writer, terminal: true, encoding: Encoding::Utf8 };
        (Out::new(sink(Box::new(std::io::sink())), sink(Box::new(memory.clone()))), memory)
    }

    /// 시험 git 의 홈 폴더 이름(`dir` 아래). 전역 git 설정은 그 안의 `.gitconfig` 다(git 2.25 는 전역 설정 파일을 가리키는 환경 변수(2.32 부터)를 읽지 않는다).
    pub const GIT_HOME: &str = "git-home";

    /// 시험 프로세스 환경에서 git 설정·탐색에 닿는 값을 끊은 환경 표(사용자 전역 git 설정을 읽지 않는다). `HOME` 은
    /// `dir/git-home` 이고 `XDG_CONFIG_HOME` 은 지운다.
    pub fn hermetic_env(dir: &Path) -> Env {
        let mut pairs: Vec<(OsString, OsString)> = std::env::vars_os()
            .filter(|(name, _)| {
                let upper = name.to_string_lossy().to_ascii_uppercase();
                !upper.starts_with("GIT_") && upper != "XDG_CONFIG_HOME"
            })
            .collect();
        let git_home = dir.join(GIT_HOME);
        std::fs::create_dir_all(&git_home).unwrap();
        std::fs::write(git_home.join(".gitconfig"), "[user]\n\tname = t\n\temail = t@t\n[core]\n\tautocrlf = false\n").unwrap();
        let fixed: [(&str, OsString); 4] = [
            ("HOME", git_home.into_os_string()),
            ("GIT_CONFIG_NOSYSTEM", "1".into()),
            ("GIT_CEILING_DIRECTORIES", dir.as_os_str().to_os_string()),
            ("LANGUAGE", "".into()),
        ];
        for (name, value) in fixed {
            pairs.retain(|(key, _)| !key.to_string_lossy().eq_ignore_ascii_case(name));
            pairs.push((name.into(), value));
        }
        pairs.retain(|(key, _)| !key.to_string_lossy().eq_ignore_ascii_case("LC_ALL"));
        pairs.push(("LC_ALL".into(), "C".into()));
        Env::from_pairs(pairs)
    }

    /// 시험이 저장소를 꾸미는 git — 실패하면 시험 실패.
    pub fn sh(env: &Env, cwd: &Path, args: &[&str]) -> String {
        let output = RealGit::new(env).unwrap().run(cwd, args, &[], None).unwrap();
        assert_eq!(output.code, 0, "git {args:?}: {}", output.stderr);
        output.stdout
    }

    /// 이미 파일을 둔 임시 홈을 커밋 하나가 있는 git 저장소로 만든다(원격 없음).
    pub fn start_home(env: &Env, root: &Path) {
        sh(env, root, &["init", "-q"]);
        sh(env, root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        let ignored = root.join(".project_manager").join(".gitignore");
        std::fs::write(&ignored, ".local/\n").unwrap();
        sh(env, root, &["add", "-A"]);
        sh(env, root, &["commit", "-q", "-m", "start"]);
    }

    /// 실제 git 홈 하나: `dir/remote.git`(bare), `dir/home/.project_manager/board`(그 clone). 처음 커밋에는 열린 티켓
    /// `T-0001`·`T-0002`, `areas.md` 와 이미 선언된 루트 파일이 있다.
    pub struct GitHome {
        pub dir: PlainDir,
        pub env: Env,
        pub home: Home,
    }

    /// 시험 임시 폴더를 Windows `canonicalize` 의 `\\?\` 접두 없는 표기로 쓴다(git 은 그 접두가 붙은 설정 파일 경로를
    /// 읽지 못한다).
    pub struct PlainDir {
        _dir: TempDir,
        plain: PathBuf,
    }

    impl PlainDir {
        pub fn new() -> PlainDir {
            let dir = TempDir::new();
            let text = display(dir.path());
            let plain = PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text));
            PlainDir { _dir: dir, plain }
        }

        pub fn path(&self) -> &Path {
            &self.plain
        }
    }

    pub const TICKET_TEXT: &str = "---\nid: T-0001\ntitle: 잡을 티켓\nstatus: open\n---\n본문\n";

    impl GitHome {
        pub fn new() -> GitHome {
            let dir = PlainDir::new();
            let env = hermetic_env(dir.path());
            let remote = dir.path().join("remote.git");
            sh(&env, dir.path(), &["init", "-q", "--bare", &display(&remote)]);
            sh(&env, dir.path(), &["--git-dir", &display(&remote), "symbolic-ref", "HEAD", "refs/heads/main"]);
            let seed = dir.path().join("seed");
            sh(&env, dir.path(), &["clone", "-q", &display(&remote), &display(&seed)]);
            // 빈 저장소를 받은 clone 의 가지: git 2.31 미만은 원격 HEAD 를 받지 않아 master 로 시작한다.
            sh(&env, &seed, &["symbolic-ref", "HEAD", "refs/heads/main"]);
            for status in ["open", "claimed", "blocked", "done", "discarded"] {
                std::fs::create_dir_all(seed.join("tickets").join(status)).unwrap();
            }
            std::fs::write(seed.join("tickets/open/T-0001-a.md"), TICKET_TEXT).unwrap();
            std::fs::write(seed.join("tickets/open/T-0002-b.md"), TICKET_TEXT.replace("T-0001", "T-0002")).unwrap();
            std::fs::write(seed.join("areas.md"), "| prefix | 영역 |\n").unwrap();
            std::fs::write(seed.join("notes.md"), "original\n").unwrap();
            std::fs::write(seed.join(".gitattributes"), pm_core::board_git_rules::gitattributes_block()).unwrap();
            sh(&env, &seed, &["add", "-A"]);
            sh(&env, &seed, &["commit", "-q", "-m", "init"]);
            sh(&env, &seed, &["push", "-q", "origin", "main"]);
            let root = dir.path().join("home");
            let board = root.join(".project_manager").join("board");
            std::fs::create_dir_all(root.join(".project_manager")).unwrap();
            sh(&env, dir.path(), &["clone", "-q", &display(&remote), &display(&board)]);
            for status in ["open", "claimed", "blocked", "done", "discarded"] {
                std::fs::create_dir_all(board.join("tickets").join(status)).unwrap();
            }
            let home = home_at(&root, None, None).unwrap();
            GitHome { dir, env, home }
        }

        pub fn board(&self) -> &Path {
            &self.home.board_root
        }

        pub fn git(&self, args: &[&str]) -> String {
            sh(&self.env, self.board(), args)
        }

        pub fn ticket(&self, status: &str, name: &str) -> PathBuf {
            self.board().join("tickets").join(status).join(name)
        }

    }
}

#[cfg(test)]
mod tests {
    //! `test_board_list_freshness.py` 의 판정 시험, `test_board_git_sync.py` 의 조회 시험, 실패 자리별 엔진 오류.
    use super::testhome::GitHome;
    use super::*;
    use crate::git::scripted::{ok, ScriptedGit};
    use crate::git::RealGit;
    use crate::paths::home_at;
    use std::fs;

    fn git_board() -> (crate::tempdir::TempDir, Home) {
        let dir = crate::tempdir::TempDir::new();
        let board = dir.path().join(".project_manager").join("board");
        fs::create_dir_all(board.join("tickets")).unwrap();
        fs::create_dir_all(board.join(".git")).unwrap();
        let home = home_at(dir.path(), None, None).unwrap();
        (dir, home)
    }

    /// `test_board_submodule_name_none_without_gitmodules`, `test_configure_board_submodule_noop_when_not_separated` — `.gitmodules`
    /// 가 없거나 board 를 분리하지 않은 홈은 git 을 부르지 않고 None·거짓이다(가짜 실행기는 표 밖 호출에 패닉한다).
    #[test]
    fn board_submodule_without_files_calls_no_git() {
        let dir = crate::tempdir::TempDir::new();
        let home = home_at(dir.path(), None, None).unwrap();
        let none = ScriptedGit::new();
        assert_eq!(board_submodule_name(&none, &home).unwrap(), None);
        assert!(!configure_board_submodule(&none, &home).unwrap());
        fs::create_dir_all(dir.path().join(".project_manager/board/.git")).unwrap();
        assert!(!configure_board_submodule(&none, &home).unwrap());
        assert!(none.calls.borrow().is_empty());
    }

    /// 실제 git — submodule 로 분리한 board 는 이름을 찾고 홈 설정에 `ignore = all` 을 쓴다. `.gitmodules` 에 board 가 아닌 항목만 있으면
    /// None(종료 코드 0, 맞는 path 없음), 맞는 키가 없으면(종료 코드 1) None, 홈 `.git/config.lock` 이 있으면 엔진 오류(설계 D8).
    #[test]
    fn board_submodule_with_real_git() {
        let dir = crate::tempdir::TempDir::new();
        // Windows 의 시험 임시 폴더는 `\\?\` 로 시작하는 경로이고 git 은 `-f` 인자의 그 꼴을 읽지 못한다(없는 파일로 본다).
        // 제품의 홈 뿌리처럼 그 머리가 없는 경로로 둔다(Linux 에서는 바뀌는 것이 없다).
        let root = std::path::PathBuf::from(dir.path().to_string_lossy().trim_start_matches(r"\\?\")).join("home");
        fs::create_dir_all(root.join(".project_manager/board/.git")).unwrap();
        let env = crate::env::Env::from_pairs(
            std::env::vars_os()
                .filter(|(name, _)| {
                    let upper = name.to_string_lossy().to_ascii_uppercase();
                    !upper.starts_with("GIT_") && !["HOME", "XDG_CONFIG_HOME"].contains(&upper.as_str())
                })
                .chain([
                    ("HOME".into(), dir.path().join("no-gitconfig").into_os_string()),
                    ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
                    ("GIT_CEILING_DIRECTORIES".into(), dir.path().as_os_str().to_os_string()),
                ]),
        );
        let git = RealGit::new(&env).unwrap();
        assert_eq!(git.run(&root, &["init", "-q"], &[], None).unwrap().code, 0);
        let home = home_at(&root, None, None).unwrap();
        fs::write(root.join(".gitmodules"), "[submodule \"vendor\"]\n\tpath = vendor/x\n").unwrap();
        assert_eq!(board_submodule_name(&git, &home).unwrap(), None);
        fs::write(root.join(".gitmodules"), "[core]\n\tx = 1\n").unwrap();
        assert_eq!(board_submodule_name(&git, &home).unwrap(), None);
        fs::write(root.join(".gitmodules"), "[submodule \"pm-board\"]\n\tpath = .project_manager/board\n\turl = ../b.git\n").unwrap();
        assert_eq!(board_submodule_name(&git, &home).unwrap().as_deref(), Some("pm-board"));
        fs::write(root.join(".git/config.lock"), "").unwrap();
        let error = configure_board_submodule(&git, &home).unwrap_err();
        assert_eq!(error.kind, "명령 실패");
        fs::remove_file(root.join(".git/config.lock")).unwrap();
        assert!(configure_board_submodule(&git, &home).unwrap());
        let value = git.run(&root, &["config", "submodule.pm-board.ignore"], &[], None).unwrap();
        assert_eq!(value.stdout, "all\n");
        fs::write(root.join(".gitmodules"), "[broken\n").unwrap();
        assert!(board_submodule_name(&git, &home).is_err());
    }

    fn fetch_head(dir: &Path, age: Duration) -> String {
        let p = dir.join("FETCH_HEAD");
        fs::write(&p, "x").unwrap();
        let t = SystemTime::now() - age;
        fs::File::options().write(true).open(&p).unwrap().set_modified(t).unwrap();
        p.to_string_lossy().into_owned()
    }

    const FETCH_HEAD_PATH: [&str; 3] = ["rev-parse", "--git-path", "FETCH_HEAD"];
    const SYMBOLIC: [&str; 3] = ["symbolic-ref", "-q", "HEAD"];
    const AHEAD_BEHIND: [&str; 4] = ["rev-list", "--left-right", "--count", "HEAD...@{u}"];
    const STATUS: [&str; 2] = ["status", "--porcelain"];
    const ABBREV: [&str; 3] = ["rev-parse", "--abbrev-ref", "HEAD"];
    const CONFIG: [&str; 4] = ["config", "--get-regexp", "-z", UPSTREAM_CONFIG_PATTERN];

    /// 받기 줄 조회 답(`FakeGit` 을 대신한다). fetch 종료 코드, ahead·behind 출력, detached, 상태 출력, FETCH_HEAD 경로.
    fn freshness_git(fetch_code: i32, ab: &'static str, detached: bool, dirty: &'static str, fetch_head: Option<String>) -> ScriptedGit {
        ScriptedGit::new()
            .answer(&["fetch", "origin"], move || ok(fetch_code, "", ""))
            .answer(&AHEAD_BEHIND, move || ok(0, ab, ""))
            .answer(&SYMBOLIC, move || ok(if detached { 1 } else { 0 }, "refs/heads/main\n", ""))
            .answer(&STATUS, move || ok(0, dirty, ""))
            .answer(&FETCH_HEAD_PATH, move || match &fetch_head {
                Some(path) => ok(0, &format!("{path}\n"), ""),
                None => ok(128, "", ""),
            })
    }

    fn engine_error(result: Result<impl std::fmt::Debug, EngineError>) -> EngineError {
        result.expect_err("엔진 오류여야 한다")
    }

    #[test]
    fn freshness_line_online_up_to_date() {
        let (_d, home) = git_board();
        let git = freshness_git(0, "0\t0", false, "", None);
        assert_eq!(freshness(&git, &home, &Env::capture()).unwrap(), (Some("board-git: 최신".into()), true));
    }

    #[test]
    fn freshness_line_offline_undetermined() {
        let (_d, home) = git_board();
        let git = freshness_git(1, "0\t0", false, "", None);
        let (line, verified) = freshness(&git, &home, &Env::capture()).unwrap();
        let line = line.unwrap();
        assert!(line.contains("판정불가 — 옛 복사본일 수 있음") && !line.contains("최신"));
        assert!(!verified);
    }

    #[test]
    fn freshness_line_behind_warns() {
        let (_d, home) = git_board();
        let git = freshness_git(0, "0\t3", false, "", None);
        let line = freshness(&git, &home, &Env::capture()).unwrap().0.unwrap();
        assert!(line.contains("behind 3") && line.contains("수동 동기 필요"));
    }

    #[test]
    fn freshness_line_solo_non_git_omitted() {
        let dir = crate::tempdir::TempDir::new();
        fs::create_dir_all(dir.path().join(".project_manager/board/tickets")).unwrap();
        let home = home_at(dir.path(), None, None).unwrap();
        let git = ScriptedGit::new();
        assert_eq!(freshness(&git, &home, &Env::capture()).unwrap(), (None, false));
        assert!(git.calls.borrow().is_empty());
    }

    #[test]
    fn fetch_head_ttl() {
        let (d, home) = git_board();
        let fresh = freshness_git(0, "0\t0", false, "", Some(fetch_head(d.path(), Duration::from_secs(5))));
        assert!(fetch_head_fresh(&fresh, &home, FRESHNESS_FETCH_TTL).unwrap());
        let stale = freshness_git(0, "0\t0", false, "", Some(fetch_head(d.path(), Duration::from_secs(600))));
        assert!(!fetch_head_fresh(&stale, &home, FRESHNESS_FETCH_TTL).unwrap());
        let absent = freshness_git(0, "0\t0", false, "", Some(d.path().join("nope").to_string_lossy().into()));
        assert!(!fetch_head_fresh(&absent, &home, FRESHNESS_FETCH_TTL).unwrap());
        let no_path = freshness_git(0, "0\t0", false, "", None);
        assert!(!fetch_head_fresh(&no_path, &home, FRESHNESS_FETCH_TTL).unwrap());
    }

    #[test]
    fn freshness_skips_fetch_when_fetch_head_fresh_and_uses_5s_timeout_otherwise() {
        let (d, home) = git_board();
        let fresh = freshness_git(0, "0\t0", false, "", Some(fetch_head(d.path(), Duration::from_secs(1))));
        assert_eq!(freshness(&fresh, &home, &Env::capture()).unwrap().0.as_deref(), Some("board-git: 최신"));
        assert_eq!(fresh.count(&["fetch", "origin"]), 0);
        let stale = freshness_git(0, "0\t0", false, "", Some(fetch_head(d.path(), Duration::from_secs(600))));
        freshness(&stale, &home, &Env::capture()).unwrap();
        let calls = stale.calls.borrow();
        let fetches: Vec<_> = calls.iter().filter(|(_, args, _, _)| args[0] == "fetch").collect();
        assert_eq!(fetches.len(), 1);
        assert_eq!(fetches[0].3, Some(Duration::from_secs(5)));
        assert!(calls.iter().all(|(_, _, env_add, _)| env_add.is_empty()), "board git 호출에 표시 언어를 정하지 않는다");
    }

    #[test]
    fn freshness_fetch_timeout_is_fetch_failure_not_engine_error() {
        let (_d, home) = git_board();
        let git = ScriptedGit::new()
            .answer(&FETCH_HEAD_PATH, || ok(128, "", ""))
            .answer(&["fetch", "origin"], || crate::git::scripted::timed_out(Path::new("/b"), &["fetch", "origin"], FRESHNESS_FETCH_TIMEOUT))
            .answer(&SYMBOLIC, || ok(0, "refs/heads/main\n", ""))
            .answer(&AHEAD_BEHIND, || ok(0, "0\t0", ""));
        let (line, verified) = freshness(&git, &home, &Env::capture()).unwrap();
        assert!(line.unwrap().contains("⚠ fetch 실패"));
        assert!(!verified);
    }

    // ── 실패 자리별 엔진 오류 (설계 "board_git.rs 실패 자리 분류" 14곳) ─────────────

    fn missing() -> Result<GitOutput, GitError> {
        Err(GitError::Missing)
    }

    fn query_timeout() -> Result<GitOutput, GitError> {
        Err(GitError::Timeout { argv: vec!["git".into()], after: BOARD_GIT_TIMEOUT })
    }

    #[test]
    fn enabled_os_error_is_engine_error() {
        // 행 22: `.git` 확인의 OS 오류(중간이 폴더 아님은 없음, 고리 링크는 엔진 오류).
        let dir = crate::tempdir::TempDir::new();
        fs::create_dir_all(dir.path().join(".project_manager")).unwrap();
        fs::write(dir.path().join(".project_manager/board"), "파일").unwrap();
        let home = home_at(dir.path(), None, None).unwrap();
        assert!(!enabled(&home, &Env::capture()).unwrap(), "중간이 파일이면 없음");
        #[cfg(unix)]
        {
            let (_d, home) = git_board();
            fs::remove_dir_all(home.board_root.join(".git")).unwrap();
            std::os::unix::fs::symlink(".git", home.board_root.join(".git")).unwrap();
            let error = engine_error(enabled(&home, &Env::capture()));
            assert_eq!(error.kind, "OS 오류");
            assert!(error.detail.starts_with("Too many levels of symbolic links (os error 40): "), "{}", error.detail);
        }
    }

    #[test]
    fn head_detached_git_failure_is_engine_error() {
        // 행 27: 0 거짓, 1 참, 128·실행 실패·시간 초과는 엔진 오류.
        let (_d, home) = git_board();
        let answer = |code| ScriptedGit::new().answer(&SYMBOLIC, move || ok(code, "", "fatal: bad\n"));
        assert!(!head_detached(&answer(0), &home).unwrap());
        assert!(head_detached(&answer(1), &home).unwrap());
        let error = engine_error(head_detached(&answer(128), &home));
        assert_eq!(error.kind, "명령 실패");
        assert!(error.detail.ends_with("'symbolic-ref', '-q', 'HEAD']' returned non-zero exit status 128."), "{}", error.detail);
        assert_eq!(error.causes, ["fatal: bad"]);
        assert_eq!(engine_error(head_detached(&ScriptedGit::new().answer(&SYMBOLIC, missing), &home)).kind, "OS 오류");
        assert_eq!(engine_error(head_detached(&ScriptedGit::new().answer(&SYMBOLIC, query_timeout), &home)).kind, "시간 초과");
    }

    #[test]
    fn status_git_failure_is_engine_error() {
        // 행 36.
        let (_d, home) = git_board();
        assert_eq!(status_porcelain(&ScriptedGit::new().answer(&STATUS, || ok(0, " M a\n", "")), &home).unwrap(), " M a\n");
        assert_eq!(engine_error(status_porcelain(&ScriptedGit::new().answer(&STATUS, || ok(128, "", "")), &home)).kind, "명령 실패");
        assert_eq!(engine_error(status_porcelain(&ScriptedGit::new().answer(&STATUS, missing), &home)).kind, "OS 오류");
    }

    #[test]
    fn upstream_reads_config_once_and_failures_are_engine_errors() {
        // 행 56·64·65: 브랜치 읽기 실패는 None, 실행 실패는 엔진 오류. config 는 한 번(B1), 0·1 밖은 엔진 오류.
        let (_d, home) = git_board();
        let config = "branch.main.remote\norigin\0branch.main.merge\nrefs/heads/main\0remote.origin.url\n/x\0";
        let git = ScriptedGit::new().answer(&ABBREV, || ok(0, "main\n", "")).answer(&CONFIG, move || ok(0, config, ""));
        let up = upstream(&git, &home).unwrap().unwrap();
        assert_eq!(up, Upstream { remote: "origin".into(), branch: "main".into(), merge_ref: "refs/heads/main".into() });
        assert_eq!(up.tracking(), "refs/remotes/origin/main");
        let args: Vec<Vec<String>> = git.calls.borrow().iter().map(|(_, a, _, _)| a.clone()).collect();
        assert_eq!(args, [ABBREV.map(String::from).to_vec(), CONFIG.map(String::from).to_vec()]);
        assert_eq!(upstream(&ScriptedGit::new().answer(&ABBREV, || ok(128, "", "")), &home).unwrap(), None);
        assert_eq!(upstream(&ScriptedGit::new().answer(&ABBREV, || ok(0, "HEAD\n", "")), &home).unwrap(), None);
        assert_eq!(engine_error(upstream(&ScriptedGit::new().answer(&ABBREV, missing), &home)).kind, "OS 오류");
        let none = ScriptedGit::new().answer(&ABBREV, || ok(0, "main\n", "")).answer(&CONFIG, || ok(1, "", ""));
        assert_eq!(upstream(&none, &home).unwrap(), None);
        let broken = ScriptedGit::new().answer(&ABBREV, || ok(0, "main\n", "")).answer(&CONFIG, || ok(3, "", "error: bad config\n"));
        assert_eq!(engine_error(upstream(&broken, &home)).kind, "명령 실패");
        let slow = ScriptedGit::new().answer(&ABBREV, || ok(0, "main\n", "")).answer(&CONFIG, query_timeout);
        assert_eq!(engine_error(upstream(&slow, &home)).kind, "시간 초과");
    }

    #[test]
    fn config_takes_last_value_and_keeps_subsection_case() {
        let config = BoardGitConfig::parse(
            "branch.main.remote\norigin\0branch.main.merge\nrefs/heads/main\0branch.main.remote\nsecond\0\
             branch.Main.remote\nupper\0branch.Main.merge\nrefs/heads/Main\0branch.dep.remote\ndep\0",
        );
        assert_eq!(config.upstream("main").unwrap().remote, "second", "같은 키가 여럿이면 마지막 값");
        assert_eq!(config.upstream("Main").unwrap().remote, "upper", "하위 섹션은 대소문자를 가린다");
        assert_eq!(config.upstream("Dep"), None, "옛 꼴 섹션은 소문자 키로만 읽힌다");
        assert_eq!(config.upstream("dep"), None, "merge 키가 없으면 None");
    }

    #[test]
    fn has_remote_counts_only_remote_url_keys() {
        assert!(BoardGitConfig::parse("remote.origin.url\n/x\0").first_remote().is_some());
        assert!(BoardGitConfig::parse("remote.a.b.url\n/x\0").first_remote().is_some());
        assert!(!BoardGitConfig::parse("remote.origin.pushurl\n/x\0remote.pushdefault\norigin\0").first_remote().is_some());
        assert!(!BoardGitConfig::parse("branch.main.remote\norigin\0").first_remote().is_some());
        assert!(!BoardGitConfig::default().first_remote().is_some());
    }

    #[test]
    fn remote_ticket_status_failures() {
        // 행 78·87: 종료 코드 실패는 None, 실행 실패는 엔진 오류, 정규식 대신 글 비교.
        let (_d, home) = git_board();
        let tree = ["ls-tree", "-r", "-z", "--name-only", "refs/remotes/origin/main", "--", "tickets/"];
        let listing = "tickets/open/T-0002-b.md\0tickets/claimed/T-0001-a.md\0";
        let git = ScriptedGit::new().answer(&tree, move || ok(0, listing, ""));
        assert_eq!(remote_ticket_status(&git, &home, "refs/remotes/origin/main", "T-0001").unwrap().as_deref(), Some("claimed"));
        assert_eq!(remote_ticket_status(&git, &home, "refs/remotes/origin/main", "T-0009").unwrap(), None);
        let no_ref = ScriptedGit::new().answer(&tree, || ok(128, "", ""));
        assert_eq!(remote_ticket_status(&no_ref, &home, "refs/remotes/origin/main", "T-0001").unwrap(), None);
        let failing = ScriptedGit::new().answer(&tree, missing);
        assert_eq!(engine_error(remote_ticket_status(&failing, &home, "refs/remotes/origin/main", "T-0001")).kind, "OS 오류");
    }

    #[test]
    fn behind_failures() {
        // 행 96·100.
        let (_d, home) = git_board();
        let count = ["rev-list", "--count", "HEAD..refs/remotes/origin/main"];
        let answer = |code, out: &'static str| ScriptedGit::new().answer(&count, move || ok(code, out, ""));
        assert_eq!(behind(&answer(0, "3\n"), &home, "refs/remotes/origin/main").unwrap(), Some(3));
        assert_eq!(behind(&answer(128, ""), &home, "refs/remotes/origin/main").unwrap(), None);
        let error = engine_error(behind(&answer(0, "x\n"), &home, "refs/remotes/origin/main"));
        assert_eq!((error.kind.as_str(), error.detail.as_str()), ("값 오류", "정수가 아니다: 'x'"));
        let slow = ScriptedGit::new().answer(&count, query_timeout);
        assert_eq!(engine_error(behind(&slow, &home, "refs/remotes/origin/main")).kind, "시간 초과");
    }

    #[test]
    fn fetch_head_fresh_failures() {
        // 행 105·116: 조회 실행 실패는 엔진 오류, FETCH_HEAD 확인의 OS 오류(없음 밖)는 엔진 오류.
        let (d, home) = git_board();
        assert_eq!(engine_error(fetch_head_fresh(&ScriptedGit::new().answer(&FETCH_HEAD_PATH, missing), &home, FRESHNESS_FETCH_TTL)).kind, "OS 오류");
        let through_file = d.path().join("plain");
        fs::write(&through_file, "x").unwrap();
        let path = through_file.join("FETCH_HEAD").to_string_lossy().into_owned();
        let git = ScriptedGit::new().answer(&FETCH_HEAD_PATH, move || ok(0, &format!("{path}\n"), ""));
        assert!(!fetch_head_fresh(&git, &home, FRESHNESS_FETCH_TTL).unwrap(), "중간이 파일이면 없음");
        #[cfg(unix)]
        {
            let looped = d.path().join("loop");
            std::os::unix::fs::symlink(&looped, &looped).unwrap();
            let shown = looped.to_string_lossy().into_owned();
            let git = ScriptedGit::new().answer(&FETCH_HEAD_PATH, move || ok(0, &format!("{shown}\n"), ""));
            assert!(engine_error(fetch_head_fresh(&git, &home, FRESHNESS_FETCH_TTL)).detail.starts_with("Too many levels of symbolic links (os error 40): "));
        }
    }

    #[test]
    fn freshness_fetch_and_rev_list_failures() {
        // 행 131·135·137.
        let (_d, home) = git_board();
        let base = || {
            ScriptedGit::new().answer(&FETCH_HEAD_PATH, || ok(128, "", "")).answer(&SYMBOLIC, || ok(0, "", ""))
        };
        let spawn_failure = base().answer(&["fetch", "origin"], missing).answer(&AHEAD_BEHIND, || ok(0, "0\t0", ""));
        assert_eq!(engine_error(freshness(&spawn_failure, &home, &Env::capture())).kind, "OS 오류");
        let no_upstream = base().answer(&["fetch", "origin"], || ok(0, "", "")).answer(&AHEAD_BEHIND, || ok(128, "", ""));
        assert_eq!(freshness(&no_upstream, &home, &Env::capture()).unwrap().0.unwrap(), "board-git: upstream 없음");
        let rev_list_failure = base().answer(&["fetch", "origin"], || ok(0, "", "")).answer(&AHEAD_BEHIND, missing);
        assert_eq!(engine_error(freshness(&rev_list_failure, &home, &Env::capture())).kind, "OS 오류");
        let garbled = base().answer(&["fetch", "origin"], || ok(0, "", "")).answer(&AHEAD_BEHIND, || ok(0, "x", ""));
        assert_eq!(engine_error(freshness(&garbled, &home, &Env::capture())).kind, "값 오류");
    }

    #[test]
    fn rebase_in_progress_reads_both_paths_once() {
        let (_d, home) = git_board();
        let b2 = ["rev-parse", "--git-path", "rebase-merge", "--git-path", "rebase-apply"];
        let git = ScriptedGit::new().answer(&b2, || ok(0, ".git/rebase-merge\n.git/rebase-apply\n", ""));
        assert!(!rebase_in_progress(&git, &home.board_root).unwrap());
        fs::create_dir_all(home.board_root.join(".git/rebase-apply")).unwrap();
        assert!(rebase_in_progress(&git, &home.board_root).unwrap());
        assert_eq!(git.count(&b2), 2);
        let failing = ScriptedGit::new().answer(&b2, || ok(128, "", ""));
        assert_eq!(engine_error(rebase_in_progress(&failing, &home.board_root)).kind, "명령 실패");
    }

    // ── 실제 git (test_board_git_sync.py) ────────────────────────────────

    #[test]
    fn board_git_disabled_when_legacy() {
        let dir = crate::tempdir::TempDir::new();
        fs::create_dir_all(dir.path().join(".project_manager/wiki/tickets/open")).unwrap();
        let home = home_at(dir.path(), None, None).unwrap();
        assert!(!enabled(&home, &Env::capture()).unwrap());
    }

    #[test]
    fn board_git_enabled_when_separated() {
        let h = GitHome::new();
        assert!(enabled(&h.home, &h.env).unwrap());
    }

    #[test]
    fn head_detached_false_when_on_branch() {
        let h = GitHome::new();
        assert!(!head_detached(&RealGit::new(&h.env).unwrap(), &h.home).unwrap());
    }

    #[test]
    fn head_detached_true_when_detached() {
        let h = GitHome::new();
        h.git(&["checkout", "-q", "--detach"]);
        assert!(head_detached(&RealGit::new(&h.env).unwrap(), &h.home).unwrap());
    }

    #[test]
    fn head_detached_rc128_is_engine_error() {
        // Python `head_detached_rc1_only_fatal_rc128_is_false` 의 128 갈래 — Rust 는 엔진 오류(다른 동작 3).
        let h = GitHome::new();
        fs::write(h.board().join(".git/HEAD"), "garbage\n").unwrap();
        let error = engine_error(head_detached(&RealGit::new(&h.env).unwrap(), &h.home));
        assert_eq!(error.kind, "명령 실패");
    }

    #[test]
    fn real_upstream_rebase_and_counts() {
        let h = GitHome::new();
        let git = RealGit::new(&h.env).unwrap();
        let up = upstream(&git, &h.home).unwrap().unwrap();
        assert_eq!((up.remote.as_str(), up.merge_ref.as_str()), ("origin", "refs/heads/main"));
        assert!(!rebase_in_progress(&git, h.board()).unwrap());
        assert_eq!(behind(&git, &h.home, &up.tracking()).unwrap(), Some(0));
        h.git(&["remote", "remove", "origin"]);
        let config = BoardGitConfig::read(&git, h.board()).unwrap();
        assert!(!config.first_remote().is_some());
        assert_eq!(upstream(&git, &h.home).unwrap(), None);
    }

    #[test]
    fn corrupt_index_status_is_engine_error() {
        // 다른 동작 3 의 재현(실측 13): index 가 깨지면 status 128 — Python 은 clean 으로 접는다.
        let h = GitHome::new();
        fs::write(h.board().join(".git/index"), b"garbage").unwrap();
        let error = engine_error(status_porcelain(&RealGit::new(&h.env).unwrap(), &h.home));
        assert_eq!(error.kind, "명령 실패");
    }
}
