//! 명령 시험의 git 실행기 둘(pm-infra 의 시험 실행기는 그 crate 의 `cfg(test)` 안이라 여기서 쓸 수 없다).
//!
//! - `ScriptedGit`: 인자 줄마다 정한 답(차례대로 하나씩). 표에 없는 호출은 시험 실패다.
//! - `RecordingGit`: 실제 git 을 감싸 호출 차례(작업 폴더와 인자)를 적는다. 답을 기억하지 않는다(Python 측정과 호출 수를 맞댄다).

use pm_infra::git::{ChildStreams, GitError, GitOutput, GitRunner};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(crate) fn ok(code: i32, stdout: &str) -> Result<GitOutput, GitError> {
    Ok(GitOutput { code, stdout: stdout.to_string(), stderr: String::new() })
}

pub(crate) fn failed(code: i32, stderr: &str) -> Result<GitOutput, GitError> {
    Ok(GitOutput { code, stdout: String::new(), stderr: stderr.to_string() })
}

type Answer = Box<dyn Fn() -> Result<GitOutput, GitError>>;

/// 꾸미기 git 이 훅 자리로 쓰는 없는 폴더 이름(시험 홈 임시 뿌리 아래).
const FIXTURE_NO_HOOKS: &str = "fixture-no-hooks";

/// 인자 줄마다 정한 답.
#[derive(Default)]
pub(crate) struct ScriptedGit {
    /// 대본에 없는 호출을 받는 실제 git 의 환경(없으면 시험 실패).
    otherwise: Option<Env>,
    answers: RefCell<Vec<(Vec<String>, VecDeque<Answer>)>>,
    pub calls: RefCell<Vec<(PathBuf, Vec<String>)>>,
}

impl ScriptedGit {
    pub(crate) fn new() -> ScriptedGit {
        ScriptedGit::default()
    }

    /// 대본에 없는 호출은 실제 git 으로 보낸다(기록을 커밋하는 명령에서 한 호출만 꾸밀 때).
    pub(crate) fn over_real(env: &Env) -> ScriptedGit {
        ScriptedGit { otherwise: Some(env.without(&[])), ..ScriptedGit::default() }
    }

    /// `argv` 의 다음 답 하나를 더한다(같은 인자를 여러 번 부르면 차례대로 쓴다).
    pub(crate) fn answer(self, argv: &[&str], answer: impl Fn() -> Result<GitOutput, GitError> + 'static) -> ScriptedGit {
        {
            let mut answers = self.answers.borrow_mut();
            let key: Vec<String> = argv.iter().map(|a| a.to_string()).collect();
            match answers.iter_mut().find(|(known, _)| *known == key) {
                Some((_, queue)) => queue.push_back(Box::new(answer)),
                None => answers.push((key, VecDeque::from([Box::new(answer) as Answer]))),
            }
        }
        self
    }

    pub(crate) fn argvs(&self) -> Vec<Vec<String>> {
        self.calls.borrow().iter().map(|(_, argv)| argv.clone()).collect()
    }
}

impl GitRunner for ScriptedGit {
    fn run(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>) -> Result<GitOutput, GitError> {
        let key: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        self.calls.borrow_mut().push((cwd.to_path_buf(), key.clone()));
        let mut answers = self.answers.borrow_mut();
        let Some((_, queue)) = answers.iter_mut().find(|(known, _)| *known == key) else {
            let Some(env) = &self.otherwise else { panic!("대본에 없는 git 호출: {key:?}") };
            return pm_infra::git::RealGit::new(env).unwrap().run(cwd, args, env_add, timeout);
        };
        let answer = if queue.len() > 1 { queue.pop_front().expect("답이 있다") } else { return (queue[0])() };
        answer()
    }
}

/// 실제 git 을 감싸 호출을 적는다.
pub(crate) struct RecordingGit<'a> {
    pub inner: &'a dyn GitRunner,
    pub calls: RefCell<Vec<(PathBuf, Vec<String>)>>,
}

impl<'a> RecordingGit<'a> {
    pub(crate) fn new(inner: &'a dyn GitRunner) -> RecordingGit<'a> {
        RecordingGit { inner, calls: RefCell::new(Vec::new()) }
    }

    pub(crate) fn argvs(&self) -> Vec<Vec<String>> {
        self.calls.borrow().iter().map(|(_, argv)| argv.clone()).collect()
    }

    fn note(&self, cwd: &Path, args: &[&str]) {
        self.calls.borrow_mut().push((cwd.to_path_buf(), args.iter().map(|a| a.to_string()).collect()));
    }
}

impl GitRunner for RecordingGit<'_> {
    fn run(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>) -> Result<GitOutput, GitError> {
        self.note(cwd, args);
        self.inner.run(cwd, args, env_add, timeout)
    }

    fn run_interactive(&self, cwd: &Path, args: &[&str], streams: ChildStreams, timeout: Option<Duration>) -> Result<i32, GitError> {
        self.note(cwd, args);
        self.inner.run_interactive(cwd, args, streams, timeout)
    }

    fn run_fresh(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>) -> Result<GitOutput, GitError> {
        self.note(cwd, args);
        self.inner.run_fresh(cwd, args, env_add, timeout)
    }
}

// ── 시험 홈 ──────────────────────────────────────────────────────────────

use pm_core::exit::EngineError;
use pm_core::home::Home;
use pm_infra::clock::{Clock, UtcInstant};
use pm_infra::ctx::Ctx;
use pm_infra::env::Env;
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::paths::{display, home_at};
use std::ffi::OsString;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);
/// 고정 시각(2026-12-10T00:00:00Z) — 출력과 기록에 시각이 들어가도 시험마다 같다.
const FIXED_SECS: i64 = 1_796_860_800;
/// 시험이 지우는 물려받은 환경 변수의 접두(하네스 세션 값과 git 설정 탐색 값).
const CLEARED_PREFIXES: [&str; 7] = ["GIT_", "PM_", "CLAUDE", "CODEX_", "OPENCODE", "ANTIGRAVITY", "LC_"];
const GITCONFIG_TEXT: &str = "[user]\n\tname = t\n\temail = t@t\n[core]\n\tautocrlf = false\n";

pub(crate) struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> UtcInstant {
        UtcInstant { secs: FIXED_SECS, micros: 0 }
    }
    fn local_offset(&self, _at: UtcInstant) -> Result<i32, EngineError> {
        Ok(0)
    }
}

/// 메모리 쓰기 대상.
#[derive(Clone, Default)]
pub(crate) struct Memory(Rc<RefCell<Vec<u8>>>);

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
    fn take(&self) -> String {
        String::from_utf8(std::mem::take(&mut *self.0.borrow_mut())).unwrap()
    }
}

/// 임시 PM 홈 하나(board 폴더 꼴: `.project_manager/board/tickets`). 버려질 때 지운다.
pub(crate) struct TestHome {
    pub root: PathBuf,
    pub home: Home,
    pub env: Env,
    pub out: Out,
    stdout: Memory,
    stderr: Memory,
}

impl TestHome {
    pub(crate) fn new() -> TestHome {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp");
        let dir = base.join(format!("cli-{}-{n}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        std::fs::create_dir_all(&dir).unwrap();
        let canonical = display(&dir.canonicalize().unwrap());
        let root = PathBuf::from(canonical.strip_prefix(r"\\?\").unwrap_or(&canonical));
        std::fs::create_dir_all(root.join("home/.project_manager/board/tickets")).unwrap();
        std::fs::create_dir_all(root.join("home/.project_manager/.local")).unwrap();
        // 이 pm 으로 맞춘 판 기록(맞춤 갈래 명령과 `config status` 가 읽는다).
        let running = crate::engine_identity();
        let pin = pm_core::engine_pin::EnginePin { version: running.version, commit: running.commit, release: pm_core::release_rules::DEFAULT_RELEASE_BASE.into() };
        std::fs::write(root.join("home/.project_manager/engine.pin"), pm_core::engine_pin::render_pin(&pin)).unwrap();
        let user_home = root.join(ISOLATED_USER_HOME);
        std::fs::create_dir_all(&user_home).unwrap();
        std::fs::write(user_home.join(".gitconfig"), GITCONFIG_TEXT).unwrap();
        let mut pairs: Vec<(OsString, OsString)> = std::env::vars_os()
            .filter(|(name, _)| {
                let upper = name.to_string_lossy().to_ascii_uppercase();
                !CLEARED_PREFIXES.iter().any(|prefix| upper.starts_with(prefix))
            })
            .collect();
        let isolated = isolated_user_env(&root);
        pairs.retain(|(name, _)| !isolated.iter().any(|(isolated_name, _)| name.to_string_lossy().eq_ignore_ascii_case(isolated_name)));
        pairs.extend(isolated.into_iter().map(|(name, value)| (OsString::from(name), value)));
        pairs.push(("GIT_CONFIG_NOSYSTEM".into(), "1".into()));
        pairs.push(("GIT_CEILING_DIRECTORIES".into(), root.as_os_str().to_os_string()));
        pairs.push(("LC_ALL".into(), "C".into()));
        let (stdout, stderr) = (Memory::default(), Memory::default());
        let sink = |writer: Box<dyn std::io::Write>| Sink { writer, terminal: true, encoding: Encoding::Utf8 };
        let out = Out::new(sink(Box::new(stdout.clone())), sink(Box::new(stderr.clone())));
        let home = home_at(&root.join("home"), None, None).unwrap();
        let test = TestHome { root, home, env: Env::from_pairs(pairs), out, stdout, stderr };
        // PM 홈은 자기 git 저장소의 최상위다. 원격은 없다.
        test.write(".project_manager/.gitignore", ".local/\nlocal.conf\nwiki/board.md\n");
        test.git(&test.home.root, &["init", "-q"]);
        test.git(&test.home.root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        test.git(&test.home.root, &["add", "-A"]);
        test.git(&test.home.root, &["commit", "-q", "-m", "home init"]);
        test
    }

    pub(crate) fn ctx<'a>(&'a self, git: &'a dyn GitRunner) -> Ctx<'a> {
        Ctx { home: self.home.clone(), cwd: &self.home.root, env: &self.env, git, out: &self.out, clock: &FixedClock }
    }

    /// 지금까지 쓴 (표준 출력, 표준 오류)를 가져가고 비운다.
    pub(crate) fn take(&self) -> (String, String) {
        self.out.flush();
        (self.stdout.take(), self.stderr.take())
    }

    pub(crate) fn path(&self, relative: &str) -> PathBuf {
        self.home.root.join(relative)
    }

    pub(crate) fn write(&self, relative: &str, text: &str) {
        let path = self.path(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    pub(crate) fn read(&self, relative: &str) -> String {
        std::fs::read_to_string(self.path(relative)).unwrap()
    }

    /// 시험이 저장소를 꾸미는 git — 실패하면 시험 실패. 제품 훅은 돌리지 않는다(`repo add` 가 설치한 보호 훅은 홈에 `bin/pm` 이 없어
    /// commit 을 막는다, R7-06 D10). 훅 자리를 없는 폴더로 덮어 꾸미기 커밋이 훅을 거치지 않게 한다.
    pub(crate) fn git(&self, cwd: &Path, args: &[&str]) -> String {
        let real = pm_infra::git::RealGit::new(&self.env).unwrap();
        let no_hooks = format!("core.hooksPath={}", self.root.join(FIXTURE_NO_HOOKS).display());
        let argv: Vec<&str> = ["-c", no_hooks.as_str()].into_iter().chain(args.iter().copied()).collect();
        let output = real.run(cwd, &argv, &[], None).unwrap();
        assert_eq!(output.code, 0, "git {args:?}: {}{}", output.stdout, output.stderr);
        output.stdout
    }

    /// board 폴더를 git 저장소로(board 동기가 켜진다). 지금 파일을 첫 커밋으로 둔다.
    pub(crate) fn init_board_git(&self) {
        let board = self.home.board_root.clone();
        self.git(&board, &["init", "-q"]);
        self.git(&board, &["add", "-A"]);
        self.git(&board, &["commit", "-q", "--allow-empty", "-m", "init"]);
    }
}

impl Drop for TestHome {
    fn drop(&mut self) {
        // 지우기 실패는 시험 결과가 아니다(Windows 에서 남은 핸들). 다음 실행의 `new` 가 같은 이름을 지운다.
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl TestHome {
    /// 임시 폴더의 원본 저장소(브랜치 main·develop·feat-x, 파일 `a/x.txt`·`b/y.txt`·`top.txt`). 주소(절대 경로)를 돌려준다.
    pub(crate) fn code_remote(&self, name: &str) -> String {
        let remote = self.root.join(name);
        std::fs::create_dir_all(remote.join("a")).unwrap();
        std::fs::create_dir_all(remote.join("b")).unwrap();
        self.git(&remote, &["init", "-q"]);
        self.git(&remote, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        std::fs::write(remote.join("a/x.txt"), "x\n").unwrap();
        std::fs::write(remote.join("b/y.txt"), "y\n").unwrap();
        std::fs::write(remote.join("top.txt"), "top\n").unwrap();
        self.git(&remote, &["add", "-A"]);
        self.git(&remote, &["commit", "-q", "-m", "first"]);
        self.git(&remote, &["branch", "develop"]);
        self.git(&remote, &["branch", "feat-x"]);
        display(&remote)
    }

    /// 원본을 만들고 `repo add <name> --git <원본>` 으로 등록한다(bare 와 등록 행).
    pub(crate) fn registered(&self, name: &str) -> String {
        let remote = self.code_remote(&format!("{name}-remote"));
        let real = pm_infra::git::RealGit::new(&self.env).unwrap();
        let args = crate::config_cli::RepoAddArgs {
            name: name.into(),
            git: Some(remote.clone()),
            owner: None,
            user: None,
            base: None,
            protected: None,
        };
        assert_eq!(crate::config_repo::repo_add(&self.ctx(&real), &args).unwrap(), pm_core::exit::Exit::Success);
        self.take();
        remote
    }

    /// task 하나를 기록에 만든다(`task new` 는 R3-06 이라 작업 함수를 바로 부른다).
    pub(crate) fn task(&self, name: &str) {
        let template = pm_infra::paths::task_pm_state_template_file(&self.home);
        if !template.exists() {
            std::fs::create_dir_all(template.parent().unwrap()).unwrap();
            std::fs::write(&template, "{{DATE}}\n## 세션 식별 (현재까지 사용된 이름)\n최근 N 차 (sliding window, 기본 3 차):\n").unwrap();
        }
        let real = pm_infra::git::RealGit::new(&self.env).unwrap();
        pm_infra::task_lifecycle::create_task(&self.ctx(&real), name, &[]).unwrap();
        self.take();
    }

    /// 대여 행 하나(없으면 None).
    pub(crate) fn lease(&self, slot: &str) -> Option<pm_core::worktree_records::Lease> {
        pm_infra::pool_store::read_lease(&self.home, slot).unwrap()
    }
}

impl TestHome {
    /// 대여 기록·board 폴더 아래 모든 파일의 바이트(도중 실패 뒤 홈이 그대로인지 보는 데).
    pub(crate) fn state_bytes(&self) -> Vec<(String, Vec<u8>)> {
        fn walk(dir: &Path, base: &Path, into: &mut Vec<(String, Vec<u8>)>) {
            let Ok(entries) = std::fs::read_dir(dir) else { return };
            for entry in entries {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, base, into);
                } else {
                    into.push((display(path.strip_prefix(base).unwrap()), std::fs::read(&path).unwrap()));
                }
            }
        }
        let mut files = Vec::new();
        walk(&self.home.root.join(".project_manager"), &self.home.root, &mut files);
        files.sort();
        files
    }
}

/// 홈 뿌리 git 저장소의 (HEAD, 현재 브랜치, 추적 파일 상태).
pub(crate) type HomeGitState = (String, String, String);

impl TestHome {
    /// 홈 뿌리를 git 저장소로 만들고 첫 커밋을 둔다(PM 홈처럼 작업 폴더·공용 저장소·`.local` 은 무시).
    pub(crate) fn init_home_git(&self) {
        let root = self.home.root.clone();
        std::fs::write(root.join(".gitignore"), HOME_GITIGNORE).unwrap();
        self.git(&root, &["init", "-q"]);
        self.git(&root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        self.git(&root, &["add", "-A"]);
        self.git(&root, &["commit", "-q", "-m", "home"]);
    }

    pub(crate) fn home_git_state(&self) -> HomeGitState {
        let root = self.home.root.clone();
        (
            self.git(&root, &["rev-parse", "HEAD"]),
            self.git(&root, &["symbolic-ref", "HEAD"]),
            self.git(&root, &["status", "--porcelain", "--untracked-files=no"]),
        )
    }
}

const HOME_GITIGNORE: &str = "/work/\n/.repos/\n/.project_manager/.local/\n";

/// 기록 실행기가 슬롯 폴더 안(그 폴더를 cwd 또는 `-C` 로)에서 부른 git 호출.
pub(crate) fn calls_in(git: &RecordingGit, slot_dir: &Path) -> Vec<Vec<String>> {
    let slot = display(slot_dir);
    git.calls
        .borrow()
        .iter()
        .filter(|(cwd, argv)| display(cwd).starts_with(&slot) || argv.iter().any(|arg| arg.starts_with(&slot)))
        .map(|(_, argv)| argv.clone())
        .collect()
}

/// 시험 홈 사용자 폴더 — 임시 뿌리 아래 이 이름(없어도 된다).
const ISOLATED_USER_HOME: &str = "user-home";
/// 실제 하네스 실행 파일 이름과 찾는 확장자.
const REAL_HARNESSES: [&str; 4] = ["claude", "codex", "opencode", "agy"];
const HARNESS_EXTENSIONS: [&str; 5] = ["", ".exe", ".cmd", ".bat", ".ps1"];

/// 폴더에 실제 하네스 실행 파일이 있는가.
pub(crate) fn holds_harness(dir: &Path) -> bool {
    REAL_HARNESSES.iter().any(|name| HARNESS_EXTENSIONS.iter().any(|ext| dir.join(format!("{name}{ext}")).exists()))
}

/// 시험 홈 환경에서 덮는 값(`tests/common::isolated_user_env` 와 같은 표) — 사용자 홈과 하네스 설정 폴더 변수는 `<root>/user-home` 아래,
/// PATH 는 이 프로세스 PATH 에서 실제 하네스가 든 폴더를 뺀 것. 명령이 하네스 설정 반영·현황을 거쳐도 사용자 홈과 실제 하네스에 닿지 않는다.
pub(crate) fn isolated_user_env(root: &Path) -> Vec<(&'static str, OsString)> {
    let home = root.join(ISOLATED_USER_HOME);
    let under = |parts: &[&str]| parts.iter().fold(home.clone(), |path, part| path.join(part)).into_os_string();
    let free: Vec<PathBuf> = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).filter(|dir| !holds_harness(dir)).collect();
    vec![
        ("HOME", home.clone().into_os_string()),
        ("USERPROFILE", home.clone().into_os_string()),
        ("XDG_CONFIG_HOME", under(&[".config"])),
        ("XDG_DATA_HOME", under(&[".local", "share"])),
        ("APPDATA", under(&["AppData", "Roaming"])),
        ("LOCALAPPDATA", under(&["AppData", "Local"])),
        ("CODEX_HOME", under(&[".codex"])),
        ("CLAUDE_CONFIG_DIR", under(&[".claude"])),
        ("OPENCODE_CONFIG_DIR", under(&[".config", "opencode"])),
        ("PATH", std::env::join_paths(free).unwrap()),
    ]
}

#[test]
fn test_home_env_isolates_user_dirs_and_real_harnesses() {
    let home = TestHome::new();
    for name in ["HOME", "USERPROFILE", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "APPDATA", "LOCALAPPDATA", "CODEX_HOME", "CLAUDE_CONFIG_DIR", "OPENCODE_CONFIG_DIR"] {
        let value = home.env.get_os(name).unwrap_or_else(|| panic!("{name} 없음"));
        assert!(Path::new(value).starts_with(&home.root), "{name}={value:?}");
    }
    let path = home.env.get_os("PATH").unwrap();
    assert!(std::env::split_paths(path).all(|dir| !holds_harness(&dir)), "{path:?}");
}
