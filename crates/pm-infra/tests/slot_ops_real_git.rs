//! 슬롯 작업과 실제 git (설계 12.3절, Python `real_git` 시험을 옮긴 것).
//!
//! 임시 폴더에 원격(일반 저장소)·홈(그 자체가 git 저장소, Python `_init_repo(proj)`)·공용 저장소(`.repos/<이름>.git`, `clone --bare`
//! 와 origin 받기 설정)를 만들고 엔진 함수를 실제 git 으로 부른다. 상속한 `GIT_*`·`PM_*` 를 걸러 내고 격리 전역 설정·시간대·언어를 둔다.
//! 시험 폴더는 실패해도 Drop 에서 지운다. 시각은 고정 시계다.

use pm_core::exit::EngineError;
use pm_core::worktree_records::{
    BRANCH_DELETED, BRANCH_PRESERVED, BRANCH_PRESERVED_AT_KEY, BRANCH_PRESERVED_REASON_KEY, BRANCH_REASON_ACKED,
    BRANCH_REASON_UNMERGED, BRANCH_SLOT_KEY,
};
use pm_infra::branch_store::{
    branch_children, delete_branch_by_rule, parent_ref, preserved_branches, read_branch_parent, record_branch_parent, record_preserved_branch,
    shared_default_branch,
};
use pm_infra::slot_snapshot::record_git_snapshot;
use pm_infra::worktree_status::{slot_git_status, status, RepoReads};
use pm_infra::branch_checkout::{dev, refresh, sync};
use pm_infra::git::{ChildStreams, GitError, GitOutput};
use pm_core::worktree_records::{BRANCH_REASON_CHILDREN, BRANCH_PARENT_KEY, BRANCH_REASON_DEFAULT, BRANCH_REASON_DELETE_REFUSED, BRANCH_REASON_MERGED, BRANCH_REASON_NO_PARENT, BRANCH_REASON_PARENT_GONE, BRANCH_REASON_PROTECTED, BRANCH_REASON_TIP_MOVED, ORIGIN_CONTAINS_TIP, ORIGIN_MISSING_TIP, ORIGIN_NO_BRANCH};
use pm_pycompat::pyjson::{dumps, JValue, JsonLayout};
use std::cell::RefCell;
use std::rc::Rc;
use pm_infra::branch_checkout::{create_task_branch, rebase, switch};
use pm_infra::clock::{Clock, UtcInstant};
use pm_infra::ctx::Ctx;
use pm_infra::env::Env;
use pm_infra::git::{GitRunner, RealGit};
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::paths::{display, home_at, slot_path};
use pm_infra::pool_store::list_leases;
use pm_infra::task_lifecycle::{close_task_session, create_task, end_task};
use pm_infra::worktree_git::{current_branch, SlotGit};
use pm_infra::worktree_pool::{alloc, create_slot, reconcile_worktrees, release, remove_slot, CreateSlot, SlotRefusal};
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// 2026-12-10T00:00:00Z.
const FIXED_SECONDS: i64 = 1_796_860_800;
const GIT_LIMIT: Duration = Duration::from_secs(60);

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> UtcInstant {
        UtcInstant { secs: FIXED_SECONDS, micros: 0 }
    }

    fn local_offset(&self, _at: UtcInstant) -> Result<i32, EngineError> {
        Ok(9 * 3600)
    }
}

/// 시험 하나의 폴더·환경·홈.
struct Rig {
    root: PathBuf,
    env: Env,
    home: PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// 물려받으면 지우는 변수 접두(git 설정·위치와 하네스 세션의 엔진 설정, 예: `PM_GIT_TIMEOUT`·`PM_SESSION_NAME`).
const INHERITED_PREFIXES: [&str; 2] = ["GIT_", "PM_"];

fn isolated_env(dir: &Path) -> Env {
    let mut pairs: Vec<(OsString, OsString)> = std::env::vars_os()
        .filter(|(name, _)| {
            let upper = name.to_string_lossy().to_ascii_uppercase();
            !INHERITED_PREFIXES.iter().any(|prefix| upper.starts_with(prefix))
                && !["LC_ALL", "LANGUAGE", "TZ", "HOME", "XDG_CONFIG_HOME"].contains(&upper.as_str())
        })
        .collect();
    // 시험 git 설정은 홈(`dir/git-home`)의 `.gitconfig` 다(git 2.25 는 전역 설정 파일을 가리키는 환경 변수(2.32 부터)를 읽지 않는다).
    let git_home = dir.join("git-home");
    std::fs::create_dir_all(&git_home).unwrap();
    let config = git_home.join(".gitconfig");
    std::fs::write(
        &config,
        "[user]\n\tname = alice\n\temail = alice@example.com\n[core]\n\tautocrlf = false\n\tlongpaths = true\n[protocol \"file\"]\n\tallow = always\n",
    )
    .unwrap();
    pairs.push(("HOME".into(), git_home.into_os_string()));
    pairs.push(("GIT_CONFIG_NOSYSTEM".into(), "1".into()));
    pairs.push(("GIT_CEILING_DIRECTORIES".into(), dir.as_os_str().to_os_string()));
    pairs.push(("LC_ALL".into(), "C".into()));
    pairs.push(("LANGUAGE".into(), "".into()));
    pairs.push(("TZ".into(), "UTC".into()));
    Env::from_pairs(pairs)
}

/// 표준 오류를 읽을 수 있는 출력 버퍼.
#[derive(Clone, Default)]
struct Shared(Rc<RefCell<Vec<u8>>>);

impl std::io::Write for Shared {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn captured(stderr: &Shared) -> Out {
    let sink = |writer: Shared| Sink { writer: Box::new(writer), terminal: false, encoding: Encoding::Utf8 };
    Out::new(sink(Shared::default()), sink(stderr.clone()))
}

/// 실제 git 을 부르며 인자 줄을 기록하는 실행기(Python `_spy_runner`). `hook` 은 호출 전에 불린다.
struct Spy<'a> {
    inner: RealGit<'a>,
    calls: RefCell<Vec<Vec<String>>>,
    hook: Box<dyn Fn(&[&str], usize) + 'a>,
    /// `git version` 에 이 판을 답한다(옛 git 흉내). None 이면 실제 git.
    version: Option<&'static str>,
}

impl Spy<'_> {
    fn note(&self, args: &[&str]) {
        self.calls.borrow_mut().push(args.iter().map(|arg| arg.to_string()).collect());
        (self.hook)(args, self.calls.borrow().len());
    }

    fn did(&self, args: &[&str]) -> bool {
        self.calls.borrow().iter().any(|call| call == args)
    }
}

impl GitRunner for Spy<'_> {
    fn run(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>) -> Result<GitOutput, GitError> {
        self.note(args);
        if let (Some(version), ["version"]) = (self.version, args) {
            return Ok(GitOutput { code: 0, stdout: format!("git version {version}\n"), stderr: String::new() });
        }
        self.inner.run(cwd, args, env_add, timeout)
    }

    fn run_interactive(&self, cwd: &Path, args: &[&str], streams: ChildStreams, timeout: Option<Duration>) -> Result<i32, GitError> {
        self.note(args);
        self.inner.run_interactive(cwd, args, streams, timeout)
    }

    fn run_fresh(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>) -> Result<GitOutput, GitError> {
        self.note(args);
        self.inner.run_fresh(cwd, args, env_add, timeout)
    }
}

impl Rig {
    /// 홈(git 저장소, 커밋 하나)만 있는 시험 폴더.
    fn new() -> Rig {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("slot-real-git-{}-{n}", std::process::id()));
        if root.exists() {
            std::fs::remove_dir_all(&root).unwrap();
        }
        std::fs::create_dir_all(&root).unwrap();
        let env = isolated_env(&root);
        let home = root.join("home");
        let rig = Rig { root, env, home };
        std::fs::create_dir_all(rig.home.join(".project_manager/.local")).unwrap();
        rig.init_repo(&rig.home);
        rig
    }

    fn git(&self, cwd: &Path, args: &[&str]) -> String {
        let output = RealGit::new(&self.env).unwrap().run(cwd, args, &[], Some(GIT_LIMIT)).unwrap();
        assert_eq!(output.code, 0, "git {args:?}: {}", output.stderr);
        output.stdout.trim().to_string()
    }

    fn git_code(&self, cwd: &Path, args: &[&str]) -> i32 {
        RealGit::new(&self.env).unwrap().run(cwd, args, &[], Some(GIT_LIMIT)).unwrap().code
    }

    /// Python `_init_repo` — 파일 하나, 커밋 하나, 브랜치 main.
    fn init_repo(&self, path: &Path) -> PathBuf {
        std::fs::create_dir_all(path).unwrap();
        self.git(path, &["init", "-q"]);
        self.git(path, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        std::fs::write(path.join("README.md"), "seed\n").unwrap();
        self.git(path, &["add", "README.md"]);
        self.git(path, &["commit", "-q", "-m", "seed"]);
        path.to_path_buf()
    }

    fn commit(&self, repo: &Path, file: &str, message: &str) -> String {
        std::fs::write(repo.join(file), format!("{message}\n")).unwrap();
        self.git(repo, &["add", file]);
        self.git(repo, &["commit", "-q", "-m", message]);
        self.git(repo, &["rev-parse", "HEAD"])
    }

    /// 원격 `root/<repo>-origin` 과 그 bare 사본(origin 받기 설정, 받기 끝남).
    fn bare(&self, repo: &str) -> (PathBuf, PathBuf) {
        let origin = self.init_repo(&self.root.join(format!("{repo}-origin")));
        let bare = self.home.join(".repos").join(format!("{repo}.git"));
        std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
        self.git(&self.root, &["clone", "--bare", "-q", &display(&origin), &display(&bare)]);
        self.git(&bare, &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
        self.git(&bare, &["fetch", "-q", "origin"]);
        (origin, bare)
    }

    /// Python `_mk_real_bare` — `clone --bare` 만(origin 받기 설정 없음).
    fn plain_bare(&self, repo: &str) -> PathBuf {
        let origin = self.init_repo(&self.root.join(format!("{repo}-origin")));
        let bare = self.home.join(".repos").join(format!("{repo}.git"));
        std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
        self.git(&self.root, &["clone", "--bare", "-q", &display(&origin), &display(&bare)]);
        bare
    }

    fn run<T>(&self, body: impl FnOnce(&Ctx) -> T) -> T {
        self.run_with(&RealGit::new(&self.env).unwrap(), &Shared::default(), body)
    }

    /// 실행기와 표준 오류 버퍼를 골라 엔진을 부른다.
    fn run_with<T>(&self, git: &dyn GitRunner, stderr: &Shared, body: impl FnOnce(&Ctx) -> T) -> T {
        let out = captured(stderr);
        let ctx = Ctx { home: home_at(&self.home, None, None).unwrap(), cwd: &self.home, env: &self.env, git, out: &out, clock: &FixedClock };
        body(&ctx)
    }

    fn create(&self, repo: &str, base: &str) -> String {
        let request = CreateSlot { repo, base, owner_task: None, readonly: false, folders: None };
        self.run(|ctx| create_slot(ctx, &request)).unwrap_or_else(|error| panic!("{error}")).slot
    }

    fn slot_dir(&self, slot: &str) -> PathBuf {
        slot_path(&home_at(&self.home, None, None).unwrap(), slot)
    }

    /// Python `_seat` — 슬롯을 작업 브랜치에 앉히고 부모 기록(갈라진 커밋=현재 HEAD).
    fn seat(&self, slot: &str, branch: &str, parent: &str) {
        let dir = self.slot_dir(slot);
        self.git(&dir, &["checkout", "-q", "-b", branch]);
        let head = self.git(&dir, &["rev-parse", "HEAD"]);
        let runner = RealGit::new(&self.env).unwrap();
        record_branch_parent(&SlotGit::new(&runner, &self.env, &dir).unwrap(), branch, parent, &head).unwrap();
    }

    fn spy(&self) -> Spy<'_> {
        self.spy_with(|_, _| {})
    }

    fn spy_with<'a>(&'a self, hook: impl Fn(&[&str], usize) + 'a) -> Spy<'a> {
        Spy { inner: RealGit::new(&self.env).unwrap(), calls: RefCell::new(Vec::new()), hook: Box::new(hook), version: None }
    }

    fn sha(&self, cwd: &Path, reference: &str) -> String {
        self.git(cwd, &["rev-parse", reference])
    }

    /// 저장소 행(보호 브랜치 칸).
    fn areas(&self, repo: &str, protected: &str) {
        let path = self.run(|ctx| pm_infra::paths::areas_file(&ctx.home)).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!("| repo | git | base | protected |\n|---|---|---|---|\n| {repo} | x.git | main | {protected} |\n")).unwrap();
    }

    /// Python `_mk_release_family` — origin(main, release 에 R0) 과 bare(받기 끝남).
    fn release_family(&self) -> (PathBuf, PathBuf) {
        let origin = self.init_repo(&self.root.join("A-origin"));
        self.git(&origin, &["checkout", "-q", "-b", "release"]);
        self.commit(&origin, "R0.txt", "release r0");
        self.git(&origin, &["checkout", "-q", "main"]);
        let bare = self.home.join(".repos/A.git");
        std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
        self.git(&self.root, &["clone", "--bare", "-q", &display(&origin), &display(&bare)]);
        self.git(&bare, &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
        self.git(&bare, &["fetch", "-q", "origin"]);
        (origin, bare)
    }

    /// Python `_push_local_only_commit` — bare 의 로컬 브랜치만 앞세운다(origin 은 모름).
    fn push_local_only(&self, bare: &Path, branch: &str, label: &str) -> String {
        let clone = self.root.join(format!("{branch}-local-advance-{label}"));
        self.git(&self.root, &["clone", "-q", &display(bare), &display(&clone)]);
        self.git(&clone, &["checkout", "-q", branch]);
        let tip = self.commit(&clone, &format!("LOCAL_ONLY_{label}.txt"), label);
        self.git(&clone, &["push", "-q", &display(bare), &format!("{branch}:{branch}")]);
        tip
    }

    /// Python `_seat_on_work_branch` — 작업 브랜치에 앉히고 상태 기록.
    fn seat_snapshot(&self, slot: &str, branch: &str, parent: &str) {
        self.seat(slot, branch, parent);
        self.run(|ctx| record_git_snapshot(ctx, slot, None)).unwrap();
    }

    /// Python `_family_slot` — release 꼴 원격과 슬롯 하나(앉히면 작업 브랜치 A_1).
    fn family_slot(&self, base: &str, owner_task: Option<&str>, readonly: bool, seat: bool) -> (PathBuf, PathBuf, PathBuf) {
        let (origin, bare) = self.release_family();
        let request = CreateSlot { repo: "A", base, owner_task, readonly, folders: None };
        let slot = self.run(|ctx| create_slot(ctx, &request)).unwrap_or_else(|error| panic!("{error}")).slot;
        if seat {
            self.seat_snapshot(&slot, "A_1", base);
        }
        (origin, bare, self.slot_dir(&slot))
    }

    fn slot_git<'a>(&'a self, runner: &'a RealGit<'a>, dir: &Path) -> SlotGit<'a> {
        SlotGit::new(runner, &self.env, dir).unwrap()
    }

    /// Python `_side_branch` — bare 에 브랜치(부모 위 새 커밋이나 부모 그대로)와 부모 기록.
    fn side_branch(&self, bare: &Path, name: &str, parent: &str, message: Option<&str>) -> String {
        let tip = match message {
            Some(message) => self.new_commit(bare, parent, message),
            None => self.sha(bare, parent),
        };
        self.git(bare, &["update-ref", &format!("refs/heads/{name}"), &tip]);
        let runner = RealGit::new(&self.env).unwrap();
        record_branch_parent(&self.slot_git(&runner, bare), name, parent, &self.sha(bare, parent)).unwrap();
        tip
    }

    /// Python `_new_commit` — 부모 위 새 커밋(어떤 ref 도 옮기지 않는다).
    fn new_commit(&self, repo: &Path, parent: &str, message: &str) -> String {
        let tree = self.sha(repo, &format!("{parent}^{{tree}}"));
        self.git(repo, &["commit-tree", &tree, "-p", parent, "-m", message])
    }

    fn branch_exists(&self, bare: &Path, branch: &str) -> bool {
        self.git_code(bare, &["show-ref", "--verify", "--quiet", &format!("refs/heads/{branch}")]) == 0
    }

    fn config(&self, bare: &Path, key: &str) -> Option<String> {
        let output = RealGit::new(&self.env).unwrap().run(bare, &["config", "--get", key], &[], Some(GIT_LIMIT)).unwrap();
        (output.code == 0).then(|| output.stdout.trim().to_string())
    }
}

fn no_acks() -> BTreeSet<String> {
    BTreeSet::new()
}

// ── 만들기 ──

/// Python `test_real_git_create_slot_base_derives_from_origin_when_advanced`: 받기로 앞선 origin 기준에서 슬롯을 판다.
#[test]
fn create_slot_base_derives_from_origin_when_advanced() {
    let rig = Rig::new();
    let origin = rig.init_repo(&rig.root.join("A-origin"));
    rig.git(&origin, &["checkout", "-q", "-b", "develop"]);
    rig.commit(&origin, "DEV1.txt", "develop D1");
    rig.git(&origin, &["checkout", "-q", "main"]);
    let bare = rig.home.join(".repos/A.git");
    std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
    rig.git(&rig.root, &["clone", "--bare", "-q", &display(&origin), &display(&bare)]);
    rig.git(&bare, &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
    rig.git(&bare, &["fetch", "-q", "origin"]);
    rig.git(&origin, &["checkout", "-q", "develop"]);
    let tip = rig.commit(&origin, "DEV2.txt", "develop D2");
    assert_ne!(rig.git(&bare, &["rev-parse", "refs/heads/develop"]), tip);
    assert_eq!(rig.create("A", "develop"), "work/A_1");
    let dir = rig.slot_dir("work/A_1");
    assert_eq!(rig.git(&dir, &["rev-parse", "HEAD"]), tip);
    assert!(dir.join("DEV2.txt").exists());
}

/// Python `test_real_git_create_slot_base_starts_detached_at_base`·`…_makes_no_branch`·`…_records_no_parent`.
#[test]
fn create_slot_starts_detached_without_branch_or_parent() {
    let rig = Rig::new();
    let (_, bare) = rig.bare("A");
    rig.git(&bare, &["config", "branch.autoSetupMerge", "true"]);
    let before = rig.git(&bare, &["for-each-ref", "--format=%(refname)", "refs/heads"]);
    let branch_config = |rig: &Rig| RealGit::new(&rig.env).unwrap().run(&bare, &["config", "--get-regexp", r"^branch\."], &[], Some(GIT_LIMIT)).unwrap().stdout;
    let config_before = branch_config(&rig);
    rig.create("A", "main");
    let dir = rig.slot_dir("work/A_1");
    assert_eq!(rig.sha(&dir, "HEAD"), rig.sha(&bare, "refs/remotes/origin/main"));
    assert_eq!(branch_config(&rig), config_before, "branch.* 설정을 만들었다");
    assert!(rows_git_has_no_base(&rig, "work/A_1"));
    assert_eq!(rig.git_code(&dir, &["symbolic-ref", "-q", "HEAD"]), 1, "detached");
    assert_eq!(rig.git(&bare, &["for-each-ref", "--format=%(refname)", "refs/heads"]), before);
    assert_eq!(rig.git_code(&bare, &["config", "--get-regexp", r"^branch\..*\.pm-parent$"]), 1);
    let rows = rig.run(|ctx| list_leases(&ctx.home)).unwrap();
    assert_eq!((rows[0].slot.as_str(), rows[0].state.as_str(), rows[0].session.as_str()), ("work/A_1", "idle", ""));
    assert_eq!(rig.git(&dir, &["rev-parse", "--abbrev-ref", "HEAD"]), "HEAD");
    assert_eq!(std::fs::read_to_string(dir.join("README.md")).unwrap(), "seed\n", "슬롯이 그 저장소의 작업 폴더가 아니다");
    let common = rig.git(&dir, &["rev-parse", "--git-common-dir"]);
    assert_eq!(std::fs::canonicalize(common).unwrap(), std::fs::canonicalize(&bare).unwrap());
    assert_eq!(rig.run(|ctx| release(ctx, "work/A_1", None)).unwrap().state, "idle");
    // 단언 대조로 더함(Python `test_real_git_create_slot_base_starts_detached_at_base`): origin 받기 설정 없는 공용 저장소에서 base 가
    // 로컬 develop 이면 그 끝에서 브랜치 없이 시작한다.
    let rig = Rig::new();
    let origin = rig.init_repo(&rig.root.join("A-origin"));
    rig.git(&origin, &["checkout", "-q", "-b", "develop"]);
    let develop_tip = rig.commit(&origin, "DEV_ONLY.txt", "develop-only commit");
    rig.git(&origin, &["checkout", "-q", "main"]);
    let bare = rig.home.join(".repos/A.git");
    std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
    rig.git(&rig.root, &["clone", "--bare", "-q", &display(&origin), &display(&bare)]);
    assert_eq!(rig.create("A", "develop"), "work/A_1");
    let dir = rig.slot_dir("work/A_1");
    assert_eq!((rig.git(&dir, &["rev-parse", "--abbrev-ref", "HEAD"]), rig.sha(&dir, "HEAD")), ("HEAD".to_string(), develop_tip));
    assert!(dir.join("DEV_ONLY.txt").exists());
}

fn rows_git_has_no_base(rig: &Rig, slot: &str) -> bool {
    rig.run(|ctx| list_leases(&ctx.home)).unwrap().into_iter().find(|lease| lease.slot == slot).unwrap().git.unwrap().get("base").is_none()
}

/// Python `test_real_git_create_slot_base_fetch_offline_falls_back_to_local`(U1): 원격이 없으면 경고 뒤 로컬 기준.
#[test]
fn create_slot_fetch_failure_falls_back_to_local() {
    let rig = Rig::new();
    let (_, bare) = rig.bare("A");
    rig.git(&bare, &["remote", "set-url", "origin", &display(&rig.root.join("gone.git"))]);
    let local = rig.git(&bare, &["rev-parse", "refs/heads/main"]);
    rig.create("A", "main");
    assert_eq!(rig.git(&rig.slot_dir("work/A_1"), &["rev-parse", "HEAD"]), local);
    assert_eq!(rig.git(&rig.slot_dir("work/A_1"), &["rev-parse", "--abbrev-ref", "HEAD"]), "HEAD", "브랜치 없이 시작");
}

/// Python `test_real_git_create_slot_missing_bare_raises`·`…_without_base_raises_before_side_effects`.
#[test]
fn create_slot_refusals_have_no_side_effects() {
    let rig = Rig::new();
    let missing = rig.run(|ctx| create_slot(ctx, &CreateSlot { repo: "A", base: "main", owner_task: None, readonly: false, folders: None }));
    assert_eq!(missing.unwrap_err().refusal().unwrap().type_name(), "BareRepoMissing");
    rig.bare("A");
    let no_base = rig.run(|ctx| create_slot(ctx, &CreateSlot { repo: "A", base: "", owner_task: None, readonly: false, folders: None }));
    assert_eq!(no_base.unwrap_err().refusal().unwrap().type_name(), "ValueError");
    assert!(!rig.home.join("work").exists());
    assert!(rig.run(|ctx| list_leases(&ctx.home)).unwrap().is_empty());
    let bare = rig.home.join(".repos/A.git");
    assert_eq!(rig.git(&bare, &["for-each-ref", "--format=%(refname:short)", "refs/heads"]), "main");
    let runner = RealGit::new(&rig.env).unwrap();
    assert!(branch_children(&rig.slot_git(&runner, &bare), "main").unwrap().is_empty());
}

/// Python `test_real_git_create_slot_failure_leaves_no_branch`: 없는 기준이면 되돌리고 임시 행·작업 폴더·브랜치가 남지 않는다.
#[test]
fn create_slot_failure_leaves_nothing() {
    let rig = Rig::new();
    let (_, bare) = rig.bare("A");
    let before = rig.git(&bare, &["for-each-ref", "--format=%(refname)"]);
    let error = rig.run(|ctx| create_slot(ctx, &CreateSlot { repo: "A", base: "nope", owner_task: None, readonly: false, folders: None }));
    assert!(error.is_err());
    assert!(!rig.slot_dir("work/A_1").exists());
    assert!(rig.run(|ctx| list_leases(&ctx.home)).unwrap().is_empty());
    assert_eq!(rig.git(&bare, &["for-each-ref", "--format=%(refname)"]), before);
    // 단언 대조로 더함(Python 원 시험의 갈래): URL 이 없는 submodule 은 받기에서 실패하고, 두 번 해도 되돌림 뒤 남는 것이 없다.
    let rig = Rig::new();
    let origin = rig.init_repo(&rig.root.join("A-origin"));
    let head = rig.sha(&origin, "HEAD");
    let missing = display(&rig.root.join("missing-sub-origin")).replace('\\', "/");
    std::fs::write(origin.join(".gitmodules"), format!("[submodule \"vendor/sub\"]\n\tpath = vendor/sub\n\turl = {missing}\n")).unwrap();
    rig.git(&origin, &["add", ".gitmodules"]);
    rig.git(&origin, &["update-index", "--add", "--cacheinfo", &format!("160000,{head},vendor/sub")]);
    rig.git(&origin, &["commit", "-q", "-m", "broken submodule"]);
    let bare = rig.home.join(".repos/A.git");
    std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
    rig.git(&rig.root, &["clone", "--bare", "-q", &display(&origin), &display(&bare)]);
    let branch_config = |rig: &Rig| RealGit::new(&rig.env).unwrap().run(&bare, &["config", "--get-regexp", r"^branch\."], &[], Some(GIT_LIMIT)).unwrap().stdout;
    let config_before = branch_config(&rig);
    for attempt in 0..2 {
        let error = rig.run(|ctx| create_slot(ctx, &CreateSlot { repo: "A", base: "main", owner_task: None, readonly: false, folders: None })).unwrap_err();
        let text = error.to_string();
        assert!(text.contains("submodule init failed") && !text.contains("이미"), "{attempt}: {text}");
        assert_eq!(slot_name_refs(&rig, &bare), "");
        assert_eq!(branch_config(&rig), config_before);
        assert!(!rig.slot_dir("work/A_1").exists());
        assert!(rig.run(|ctx| list_leases(&ctx.home)).unwrap().is_empty());
    }
}

/// Python `test_real_git_submodule_init_in_new_slot`: 새 슬롯의 submodule 을 받는다.
#[test]
fn submodule_init_in_new_slot() {
    let rig = Rig::new();
    let sub = rig.init_repo(&rig.root.join("A-sub"));
    let origin = rig.init_repo(&rig.root.join("A-origin"));
    rig.git(&origin, &["submodule", "add", "-q", &display(&sub), "sub"]);
    rig.git(&origin, &["commit", "-q", "-m", "add sub"]);
    let bare = rig.home.join(".repos/A.git");
    std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
    rig.git(&rig.root, &["clone", "--bare", "-q", &display(&origin), &display(&bare)]);
    rig.create("A", "main");
    assert_eq!(std::fs::read_to_string(rig.slot_dir("work/A_1").join("sub/README.md")).unwrap(), "seed\n");
}

// ── 대여·반납·대조 ──

/// Python `test_real_git_list_git_worktrees_and_reconcile`·`test_real_git_create_slot_branch_checkout_and_release`(행 값 단언).
#[test]
fn alloc_release_and_reconcile() {
    let rig = Rig::new();
    rig.bare("A");
    rig.create("A", "main");
    let lease = rig.run(|ctx| alloc(ctx, "A", "t1", None)).unwrap();
    assert_eq!((lease.slot.as_str(), lease.state.as_str(), lease.session.as_str()), ("work/A_1", "leased", "t1"));
    let released = rig.run(|ctx| release(ctx, "work/A_1", Some("t1"))).unwrap();
    assert_eq!((released.state.as_str(), released.session.as_str()), ("idle", ""));
    let report = rig.run(reconcile_worktrees).unwrap();
    assert!(report.orphans.is_empty() && report.stale.is_empty() && report.incomplete.is_empty(), "{report:?}");
    rig.git(&rig.home.join(".repos/A.git"), &["worktree", "add", "-q", "--detach", &display(&rig.slot_dir("work/A_5")), "main"]);
    let report = rig.run(reconcile_worktrees).unwrap();
    assert_eq!(report.orphans.iter().map(|tree| tree.slot.clone().unwrap()).collect::<Vec<_>>(), ["work/A_5"]);
    // 단언 대조로 더함(Python `test_real_git_list_git_worktrees_and_reconcile`): 목록의 브랜치·bare 항목, 폴더를 지운 행은 stale.
    rig.seat("work/A_1", "A_1", "main");
    let trees = rig.run(|ctx| pm_infra::worktree_git::list_git_worktrees(ctx, Some("A"))).unwrap();
    let slot_tree = trees.iter().find(|tree| tree.slot.as_deref() == Some("work/A_1")).unwrap();
    assert_eq!((slot_tree.branch.as_deref(), slot_tree.bare), (Some("A_1"), false));
    assert!(trees.iter().any(|tree| tree.bare && tree.slot.is_none()), "bare 항목(slot 없음)이 없다");
    rig.git(&rig.home.join(".repos/A.git"), &["worktree", "remove", "--force", &display(&rig.slot_dir("work/A_1"))]);
    let report = rig.run(reconcile_worktrees).unwrap();
    assert_eq!(report.stale.iter().map(|lease| lease.slot.as_str()).collect::<Vec<_>>(), ["work/A_1"]);
}

// ── 지우기 ──

/// Python `test_real_git_remove_slot_preserves_unmerged_branch_and_deletes_it_with_branch_ack`: 안 합쳐진 브랜치는 보존 기록
/// 셋(슬롯·시각·사유)과 함께 남고, 승인하면 지운다.
#[test]
fn remove_slot_preserves_unmerged_branch_and_deletes_it_with_ack() {
    let rig = Rig::new();
    let (_, bare) = rig.bare("A");
    rig.create("A", "main");
    rig.create("A", "main");
    for (slot, branch) in [("work/A_1", "A_1"), ("work/A_2", "A_2")] {
        rig.seat(slot, branch, "main");
        rig.commit(&rig.slot_dir(slot), "wip.txt", "unmerged work");
    }
    let kept = rig.run(|ctx| remove_slot(ctx, "work/A_1", false, &no_acks())).unwrap().unwrap();
    let deletion = kept.branch_deletion.unwrap();
    assert_eq!((deletion.action.as_str(), deletion.reason.as_str()), (BRANCH_PRESERVED, BRANCH_REASON_UNMERGED));
    assert!(!rig.slot_dir("work/A_1").exists());
    assert!(rig.branch_exists(&bare, "A_1"), "합쳐지지 않은 브랜치가 승인 없이 지워졌다");
    assert_eq!(rig.config(&bare, &format!("branch.A_1.{BRANCH_SLOT_KEY}")).as_deref(), Some("work/A_1"));
    assert_eq!(rig.config(&bare, &format!("branch.A_1.{BRANCH_PRESERVED_REASON_KEY}")).as_deref(), Some(BRANCH_REASON_UNMERGED));
    assert_eq!(rig.config(&bare, &format!("branch.A_1.{BRANCH_PRESERVED_AT_KEY}")).as_deref(), Some("2026-12-10T00:00:00+00:00"));
    // 단언 대조로 더함(Python `test_real_git_deleted_branch_has_no_preserved_record`): 뒤에 승인해 지우면 보존 기록도 사라진다.
    let runner = RealGit::new(&rig.env).unwrap();
    let ack_a1: BTreeSet<String> = ["A_1".to_string()].into();
    let later = rig.run(|ctx| delete_branch_by_rule(&ctx.home, &rig.slot_git(&runner, &bare), "A_1", "A", &ack_a1)).unwrap();
    assert_eq!(later.action, BRANCH_DELETED);
    assert_eq!(rig.config(&bare, &format!("branch.A_1.{BRANCH_SLOT_KEY}")), None);
    assert!(rig.run(preserved_branches).unwrap().is_empty());
    let acks: BTreeSet<String> = ["work/A_2".to_string(), "A_2".to_string()].into();
    let gone = rig.run(|ctx| remove_slot(ctx, "work/A_2", false, &acks)).unwrap().unwrap().branch_deletion.unwrap();
    assert_eq!((gone.action.as_str(), gone.reason.as_str()), (BRANCH_DELETED, BRANCH_REASON_ACKED));
    assert!(!rig.branch_exists(&bare, "A_2"));
    assert!(rig.run(|ctx| list_leases(&ctx.home)).unwrap().is_empty());
}

/// Python `test_real_git_remove_slot_then_add_reuses_number`·`test_real_git_deleted_branch_has_no_preserved_record`.
#[test]
fn remove_slot_then_create_reuses_number() {
    let rig = Rig::new();
    let (_, bare) = rig.bare("A");
    rig.create("A", "main");
    rig.seat("work/A_1", "A_1", "main");
    let result = rig.run(|ctx| remove_slot(ctx, "work/A_1", false, &no_acks())).unwrap().unwrap();
    assert_eq!(result.branch_deletion.unwrap().action, BRANCH_DELETED, "합쳐진 브랜치는 지운다");
    assert!(!rig.slot_dir("work/A_1").exists());
    assert!(rig.run(|ctx| list_leases(&ctx.home)).unwrap().iter().all(|lease| lease.slot != "work/A_1"));
    assert_eq!(rig.config(&bare, &format!("branch.A_1.{BRANCH_SLOT_KEY}")), None);
    assert_eq!(rig.create("A", "main"), "work/A_1");
}

/// Python `test_real_git_remove_clean_slot_with_submodule_succeeds` 에 대응하는 대여 중 거절과 dirty 거절.
#[test]
fn remove_slot_refuses_leased_and_dirty() {
    let rig = Rig::new();
    rig.bare("A");
    rig.create("A", "main");
    rig.run(|ctx| alloc(ctx, "A", "t1", None)).unwrap();
    let leased = rig.run(|ctx| remove_slot(ctx, "work/A_1", false, &no_acks())).unwrap_err();
    assert_eq!(leased.refusal().unwrap().type_name(), "RemoveRefused");
    rig.run(|ctx| release(ctx, "work/A_1", Some("t1"))).unwrap();
    std::fs::write(rig.slot_dir("work/A_1").join("dirty.txt"), "x").unwrap();
    let dirty = rig.run(|ctx| remove_slot(ctx, "work/A_1", false, &no_acks())).unwrap_err();
    assert_eq!(dirty.refusal().unwrap().type_name(), "RemoveRefused");
    assert!(rig.slot_dir("work/A_1").join("dirty.txt").exists());
    assert_eq!(rig.run(|ctx| list_leases(&ctx.home)).unwrap().len(), 1);
}

// ── 브랜치 작업 ──

/// Python `test_real_git_create_task_branch_creates_from_parent_and_records`.
#[test]
fn create_task_branch_from_parent_and_records() {
    let rig = Rig::new();
    let (_, bare) = rig.bare("A");
    rig.create("A", "main");
    rig.run(|ctx| alloc(ctx, "A", "t1", None)).unwrap();
    let result = rig.run(|ctx| create_task_branch(ctx, "work/A_1", "feat", "main", "t1")).unwrap();
    assert_eq!(result.branch, "feat");
    let main_tip = rig.sha(&bare, "main");
    assert_eq!((result.requested.as_str(), result.head.as_deref()), ("feat", Some(main_tip.as_str())));
    assert_eq!(rig.sha(&rig.slot_dir("work/A_1"), "HEAD"), main_tip);
    let recorded = rig.run(|ctx| list_leases(&ctx.home)).unwrap()[0].git.clone().unwrap();
    assert_eq!((recorded.get("branch"), recorded.get("head")), (Some(&JValue::Str("feat".into())), Some(&JValue::Str(main_tip.clone()))));
    assert_eq!(rig.run(|ctx| current_branch(ctx, "work/A_1")).unwrap().as_deref(), Some("feat"));
    assert_eq!(rig.config(&bare, "branch.feat.pm-parent").as_deref(), Some("main"));
    assert_eq!(rig.config(&bare, "branch.feat.pm-fork"), Some(rig.sha(&bare, "main")));
}

/// Python `test_real_git_create_task_branch_refusals_have_no_side_effects`.
#[test]
fn create_task_branch_refusals_have_no_side_effects() {
    let rig = Rig::new();
    rig.areas("A", "main");
    let (_, _, dir) = rig.family_slot("main", Some("job"), false, true);
    let leases_file = rig.home.join(".project_manager/.local/worktree-leases.json");
    let branches = || rig.git(&dir, &["for-each-ref", "--format=%(refname:short)", "refs/heads"]);
    let (before_branches, before_head, before_records) = (branches(), rig.sha(&dir, "HEAD"), std::fs::read(&leases_file).unwrap());
    let runner = RealGit::new(&rig.env).unwrap();
    let refused = |branch: &str, parent: &str, owner: &str| -> String {
        let error = rig.run(|ctx| create_task_branch(ctx, "work/A_1", branch, parent, owner)).unwrap_err();
        assert_eq!((branches(), rig.sha(&dir, "HEAD")), (before_branches.clone(), before_head.clone()));
        assert_eq!(rig.run(|ctx| current_branch(ctx, "work/A_1")).unwrap().as_deref(), Some("A_1"));
        assert_eq!(branch_children(&rig.slot_git(&runner, &dir), "main").unwrap(), ["A_1"]);
        assert_eq!(std::fs::read(&leases_file).unwrap(), before_records);
        match error.refusal() {
            Some(SlotRefusal::TaskBranchRefused(refusal)) => refusal.reason.clone(),
            Some(SlotRefusal::NotTaskOwner(_)) => "not-owner".to_string(),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(refused("bad..name", "main", "job"), "invalid-ref");
    assert_eq!(refused("main", "main", "job"), "protected");
    assert_eq!(refused("release", "main", "job"), "exists");
    assert_eq!(refused("origin/release", "main", "job"), "ambiguous-ref");
    assert_eq!(refused("release/x", "main", "job"), "df-conflict");
    assert_eq!(refused("task/new", "no-such", "job"), "parent-missing");
    assert_eq!(refused("task/new", "main", "other"), "not-owner");
    std::fs::write(dir.join("wip.txt"), "wip\n").unwrap();
    assert_eq!(refused("task/new", "main", "job"), "dirty");
}

/// Python `_mk_family_versioned_submodule` — main 은 sub v1, feature 는 sub v2 를 가리킨다.
fn versioned_submodule_rig() -> Rig {
    let rig = Rig::new();
    let sub = rig.init_repo(&rig.root.join("sub-origin"));
    rig.commit(&sub, "lib.txt", "v1");
    let family = rig.init_repo(&rig.root.join("A-origin"));
    rig.git(&family, &["submodule", "add", "-q", &display(&sub), "vendor/sub"]);
    rig.git(&family, &["commit", "-q", "-m", "main pins sub v1"]);
    rig.commit(&sub, "lib.txt", "v2");
    rig.git(&family, &["checkout", "-q", "-b", "feature"]);
    rig.git(&family.join("vendor/sub"), &["fetch", "-q", "origin"]);
    rig.git(&family.join("vendor/sub"), &["checkout", "-q", "origin/main"]);
    rig.git(&family, &["add", "vendor/sub"]);
    rig.git(&family, &["commit", "-q", "-m", "feature pins sub v2"]);
    rig.git(&family, &["checkout", "-q", "main"]);
    let bare = rig.home.join(".repos/A.git");
    std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
    rig.git(&rig.root, &["clone", "--bare", "-q", &display(&family), &display(&bare)]);
    rig.create("A", "main");
    rig.run(|ctx| alloc(ctx, "A", "t1", None)).unwrap();
    assert_eq!(std::fs::read_to_string(rig.slot_dir("work/A_1").join("vendor/sub/lib.txt")).unwrap(), "v1\n");
    rig
}

/// Python `test_real_git_resync_detached_submodule_follows_new_branch_pin`(체크아웃은 `switch` 를 거친다).
#[test]
fn resync_detached_submodule_follows_new_branch_pin() {
    let rig = versioned_submodule_rig();
    rig.run(|ctx| switch(ctx, "work/A_1", "feature")).unwrap();
    assert_eq!(std::fs::read_to_string(rig.slot_dir("work/A_1").join("vendor/sub/lib.txt")).unwrap(), "v2\n");
}

/// Python `test_real_git_resync_on_branch_submodule_preserved`·`…_under_recurse_true`.
#[test]
fn resync_keeps_on_branch_submodule_even_under_recurse_true() {
    for recurse in [false, true] {
        let rig = versioned_submodule_rig();
        let dir = rig.slot_dir("work/A_1");
        if recurse {
            rig.git(&dir, &["config", "submodule.recurse", "true"]);
        }
        rig.git(&dir.join("vendor/sub"), &["checkout", "-q", "-b", "devwork"]);
        rig.run(|ctx| switch(ctx, "work/A_1", "feature")).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("vendor/sub/lib.txt")).unwrap(), "v1\n", "recurse={recurse}");
        assert_eq!(rig.git(&dir.join("vendor/sub"), &["symbolic-ref", "--short", "HEAD"]), "devwork");
    }
}

/// Python `test_real_git_switch_missing_branch_not_found_no_side_effects`.
#[test]
fn switch_missing_branch_changes_nothing() {
    let rig = Rig::new();
    rig.bare("A");
    rig.create("A", "main");
    rig.run(|ctx| alloc(ctx, "A", "t1", None)).unwrap();
    let head = rig.git(&rig.slot_dir("work/A_1"), &["rev-parse", "HEAD"]);
    rig.git(&rig.slot_dir("work/A_1"), &["update-ref", "refs/remotes/origin/remote-only", "HEAD"]);
    let records = rig.leases_bytes();
    for name in ["remote-only", "nope"] {
        let error = rig.run(|ctx| switch(ctx, "work/A_1", name)).unwrap_err();
        match error.refusal() {
            Some(SlotRefusal::SwitchRefused(refused)) => {
                assert_eq!(refused.reason, "not-found", "{name}");
                assert!(refused.to_string().contains("pm-config task branch"), "{refused}");
            }
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(rig.leases_bytes(), records);
    assert_eq!(rig.git(&rig.slot_dir("work/A_1"), &["for-each-ref", "--format=%(refname:short)", "refs/heads"]), "main");
    assert_eq!(rig.git(&rig.slot_dir("work/A_1"), &["rev-parse", "HEAD"]), head);
    assert_eq!(rig.git_code(&rig.slot_dir("work/A_1"), &["symbolic-ref", "-q", "HEAD"]), 1);
}

/// Python `test_real_git_rebase_no_onto_prefers_origin_when_advanced`·`test_real_git_rebase_without_parent_record_skips`.
#[test]
fn rebase_onto_advanced_origin_and_skip_without_parent() {
    let rig = Rig::new();
    let (origin, _) = rig.bare("A");
    rig.create("A", "main");
    rig.create("A", "main");
    rig.run(|ctx| alloc(ctx, "A", "t1", None)).unwrap();
    rig.run(|ctx| create_task_branch(ctx, "work/A_1", "feat", "main", "t1")).unwrap();
    rig.commit(&rig.slot_dir("work/A_1"), "mine.txt", "mine");
    let tip = rig.commit(&origin, "theirs.txt", "theirs");
    let spy = rig.spy();
    let results = rig.run_with(&spy, &Shared::default(), |ctx| rebase(ctx, &["work/A_1".to_string()], None, Some("t1"))).unwrap();
    assert_eq!(results[0].outcome, "rebased", "{results:?}");
    assert!(spy.did(&["rebase", "origin/main"]), "origin 이 앞섰는데 origin/main 을 쓰지 않았다");
    let dir = rig.slot_dir("work/A_1");
    assert_eq!(rig.git(&dir, &["merge-base", "HEAD", &tip]), tip);
    assert!(dir.join("theirs.txt").exists() && dir.join("mine.txt").exists());
    let runner = RealGit::new(&rig.env).unwrap();
    let record = read_branch_parent(&rig.slot_git(&runner, &dir), "feat").unwrap().unwrap();
    assert_eq!((record.name.as_str(), record.fork.as_deref()), ("main", Some(tip.as_str())), "분기 커밋을 옮겨 간 부모 끝으로 다시 쓴다");
    rig.run(|ctx| alloc(ctx, "A", "t1", None)).unwrap();
    rig.git(&rig.slot_dir("work/A_2"), &["checkout", "-q", "-b", "loose"]);
    let before = rig.sha(&rig.slot_dir("work/A_2"), "HEAD");
    let skipped = rig.run(|ctx| rebase(ctx, &["work/A_2".to_string()], None, Some("t1"))).unwrap();
    assert_eq!((skipped[0].outcome, skipped[0].reason.as_deref()), ("skipped", Some("no-parent")), "{skipped:?}");
    assert_eq!(rig.sha(&rig.slot_dir("work/A_2"), "HEAD"), before);
}

// ── task 종료 ──

/// task 종료(설계 D5): 보유 슬롯을 반납하고 task 폴더를 보관 자리로 옮긴다(실제 슬롯의 dirty 확인 포함).
#[test]
fn end_task_with_real_slot() {
    let rig = Rig::new();
    rig.bare("A");
    rig.create("A", "main");
    std::fs::create_dir_all(rig.home.join(".project_manager/wiki")).unwrap();
    std::fs::write(
        rig.home.join(".project_manager/wiki/pm_state.template.md"),
        "{{DATE}}\n## 세션 식별 (현재까지 사용된 이름)\n최근 N 차 (sliding window, 기본 3 차):\n",
    )
    .unwrap();
    rig.run(|ctx| create_task(ctx, "t1", &[])).unwrap();
    rig.run(|ctx| alloc(ctx, "A", "t1", None)).unwrap();
    rig.run(|ctx| close_task_session(ctx, "t1")).unwrap();
    std::fs::write(rig.slot_dir("work/A_1").join("dirty.txt"), "x").unwrap();
    let refused = rig.run(|ctx| end_task(ctx, "t1")).unwrap();
    assert_eq!(refused.dirty, ["work/A_1"]);
    std::fs::remove_file(rig.slot_dir("work/A_1").join("dirty.txt")).unwrap();
    let ended = rig.run(|ctx| end_task(ctx, "t1")).unwrap();
    assert_eq!(ended.released, ["work/A_1"]);
    assert!(ended.moved_to.unwrap().ends_with("_ended/t1-20261210"));
    assert_eq!(rig.run(|ctx| list_leases(&ctx.home)).unwrap()[0].state, "idle");
}

// ── 현재 브랜치·부모 기록 (Python test_worktree_pool.py) ──

/// Python `test_current_branch_real_git_reads_checked_out_branch`·`…_tag_collision_returns_pure_name`.
#[test]
fn current_branch_reads_checked_out_branch_and_ignores_tag_collision() {
    let rig = Rig::new();
    rig.bare("A");
    let slot = rig.create("A", "main");
    assert_eq!(rig.run(|ctx| current_branch(ctx, &slot)).unwrap(), None);
    rig.git(&rig.slot_dir(&slot), &["checkout", "-q", "-b", "a2-hotfix"]);
    assert_eq!(rig.run(|ctx| current_branch(ctx, &slot)).unwrap().as_deref(), Some("a2-hotfix"));
    rig.git(&rig.slot_dir(&slot), &["checkout", "-q", "-b", "v1.3.0"]);
    rig.git(&rig.slot_dir(&slot), &["tag", "v1.3.0"]);
    assert_eq!(rig.run(|ctx| current_branch(ctx, &slot)).unwrap().as_deref(), Some("v1.3.0"));
}

/// Python `test_real_git_branch_parent_record_read_children_round_trip`·`…_half_record_raises`·`…_follows_rename_and_delete`.
#[test]
fn branch_parent_records_round_trip_half_rename_delete() {
    let rig = Rig::new();
    let (_, bare, dir) = rig.family_slot("main", None, false, true);
    let runner = RealGit::new(&rig.env).unwrap();
    let git = rig.slot_git(&runner, &dir);
    let fork = rig.sha(&dir, "HEAD");
    rig.git(&dir, &["branch", "task/child.v2"]);
    record_branch_parent(&git, "task/child.v2", "A_1", &fork).unwrap();
    let record = read_branch_parent(&git, "task/child.v2").unwrap().unwrap();
    assert_eq!((record.name.as_str(), record.fork.as_deref()), ("A_1", Some(fork.as_str())));
    assert_eq!(branch_children(&git, "A_1").unwrap(), ["task/child.v2"]);
    assert_eq!(branch_children(&git, "main").unwrap(), ["A_1"]);
    assert!(branch_children(&git, "release").unwrap().is_empty());
    assert_eq!(read_branch_parent(&git, "no-such").unwrap(), None);
    assert_eq!(rig.git(&bare, &["config", "--get", "branch.task/child.v2.pm-parent"]), "A_1");
    rig.git(&dir, &["config", "branch.half.pm-parent", "main"]);
    assert!(read_branch_parent(&git, "half").unwrap_err().to_string().contains("손상"));
    rig.git(&dir, &["config", "--unset", "branch.half.pm-parent"]);
    rig.git(&dir, &["config", "branch.fork-only.pm-fork", &fork]);
    assert!(read_branch_parent(&git, "fork-only").unwrap_err().to_string().contains("손상"));
    rig.git(&dir, &["config", "--unset", "branch.fork-only.pm-fork"]);
    rig.git(&dir, &["branch", "child"]);
    record_branch_parent(&git, "child", "A_1", &fork).unwrap();
    rig.git(&dir, &["branch", "-m", "child", "renamed"]);
    assert_eq!(read_branch_parent(&git, "child").unwrap(), None);
    let renamed = read_branch_parent(&git, "renamed").unwrap().unwrap();
    assert_eq!((renamed.name.as_str(), renamed.fork.as_deref()), ("A_1", Some(fork.as_str())));
    assert_eq!(branch_children(&git, "A_1").unwrap(), ["renamed", "task/child.v2"]);
    rig.git(&dir, &["branch", "-d", "renamed"]);
    assert_eq!(read_branch_parent(&git, "renamed").unwrap(), None);
    assert_eq!(branch_children(&git, "A_1").unwrap(), ["task/child.v2"]);
}

/// Python `test_real_git_parent_ref_four_cases`.
#[test]
fn parent_ref_four_cases() {
    let rig = Rig::new();
    let (_, bare, dir) = rig.family_slot("main", None, false, true);
    let runner = RealGit::new(&rig.env).unwrap();
    let git = rig.slot_git(&runner, &dir);
    assert_eq!(parent_ref(&git, "no-such").unwrap(), None);
    rig.git(&dir, &["branch", "local-only"]);
    assert_eq!(parent_ref(&git, "local-only").unwrap().as_deref(), Some("local-only"));
    rig.git(&dir, &["update-ref", "refs/remotes/origin/origin-only", "HEAD"]);
    assert_eq!(parent_ref(&git, "origin-only").unwrap().as_deref(), Some("origin/origin-only"));
    assert_eq!(parent_ref(&git, "release").unwrap().as_deref(), Some("origin/release"));
    rig.push_local_only(&bare, "release", "ahead");
    assert_eq!(parent_ref(&git, "release").unwrap().as_deref(), Some("release"));
}

/// Python `test_real_git_parent_record_survives_release`.
#[test]
fn parent_record_survives_release() {
    let rig = Rig::new();
    let (_, bare, _) = rig.family_slot("main", Some("t1"), false, true);
    let runner = RealGit::new(&rig.env).unwrap();
    let git = rig.slot_git(&runner, &bare);
    let before = read_branch_parent(&git, "A_1").unwrap().unwrap();
    assert_eq!(before.name, "main");
    assert_eq!(rig.run(|ctx| release(ctx, "work/A_1", Some("t1"))).unwrap().state, "idle");
    assert_eq!(read_branch_parent(&git, "A_1").unwrap(), Some(before));
}

// ── 상태 ──

/// Python `test_real_git_slot_git_status_parent_children_stashes`.
#[test]
fn slot_git_status_parent_children_stashes() {
    let rig = Rig::new();
    let (_, bare, dir) = rig.family_slot("release", None, false, true);
    let fork = rig.sha(&bare, "refs/remotes/origin/release");
    rig.commit(&dir, "ahead.txt", "slot ahead");
    rig.git(&dir, &["branch", "child"]);
    let runner = RealGit::new(&rig.env).unwrap();
    record_branch_parent(&rig.slot_git(&runner, &dir), "child", "A_1", &rig.sha(&dir, "HEAD")).unwrap();
    std::fs::write(dir.join("R0.txt"), "changed\n").unwrap();
    rig.git(&dir, &["stash", "push", "-q", "-m", "wip"]);
    let row = rig.run(|ctx| slot_git_status(ctx, "work/A_1", &mut RepoReads::default())).unwrap();
    let keys: Vec<&str> = match &row { JValue::Obj(pairs) => pairs.iter().map(|(key, _)| key.as_str()).collect(), _ => unreachable!() };
    assert_eq!(keys, ["slot", "branch", "head", "parent", "children", "stashes", "folders", "dirty"]);
    assert_eq!(row.get("folders"), Some(&JValue::Null));
    assert_eq!(row.get("branch"), Some(&JValue::Str("A_1".into())));
    assert_eq!(
        dumps(row.get("parent").unwrap(), JsonLayout::OneLine),
        format!(r#"{{"name": "release", "fork": "{fork}", "ref": "origin/release", "ahead": 1, "behind": 0}}"#)
    );
    assert_eq!(row.get("children"), Some(&JValue::Arr(vec![JValue::Str("child".into())])));
    assert_eq!(row.get("stashes"), Some(&JValue::Int(1)));
    assert_eq!(row.get("dirty"), Some(&JValue::Bool(false)));
}

/// Python `test_real_git_readonly_slot_status_parent_from_lease_base`.
#[test]
fn readonly_slot_status_parent_from_lease_base() {
    let rig = Rig::new();
    let (_, bare, _) = rig.family_slot("release", None, true, false);
    let base = rig.sha(&bare, "refs/remotes/origin/release");
    let row = rig.run(|ctx| slot_git_status(ctx, "work/A_1", &mut RepoReads::default())).unwrap();
    assert_eq!(row.get("branch"), Some(&JValue::Null));
    assert_eq!(
        dumps(row.get("parent").unwrap(), JsonLayout::OneLine),
        format!(r#"{{"name": "release", "fork": "{base}", "ref": "origin/release", "ahead": 0, "behind": 0}}"#)
    );
    assert_eq!((row.get("children"), row.get("stashes")), (Some(&JValue::Arr(Vec::new())), Some(&JValue::Int(0))));
}

// ── 재배치·갱신 ──

/// release 꼴 원격, 슬롯 A_1 을 작업 브랜치에 앉히고 task `me` 명의로 대여.
fn rebase_rig(local_first: bool) -> (Rig, PathBuf, PathBuf, Option<String>) {
    let rig = Rig::new();
    let (origin, bare) = rig.release_family();
    let local = local_first.then(|| rig.push_local_only(&bare, "release", "r1"));
    rig.create("A", "release");
    rig.seat_snapshot("work/A_1", "A_1", "release");
    rig.run(|ctx| alloc(ctx, "A", "me", None)).unwrap();
    (rig, origin, bare, local)
}

/// Python `test_real_git_rebase_onto_explicit_uses_given_ref_not_stale_origin`.
#[test]
fn rebase_onto_explicit_uses_given_ref() {
    let (rig, _, bare, local) = rebase_rig(true);
    let local = local.unwrap();
    assert_ne!(rig.sha(&bare, "refs/remotes/origin/release"), local);
    let spy = rig.spy();
    let results = rig.run_with(&spy, &Shared::default(), |ctx| rebase(ctx, &["work/A_1".to_string()], Some("release"), Some("me"))).unwrap();
    assert_eq!(results[0].outcome, "rebased", "{:?}", results[0].reason);
    assert!(spy.did(&["rebase", "release"]) && !spy.did(&["rebase", "origin/release"]));
    assert_eq!(rig.sha(&rig.slot_dir("work/A_1"), "HEAD"), local);
}

/// Python `test_real_git_rebase_no_onto_prefers_local_when_origin_stale`·`…_stale_stderr`.
#[test]
fn rebase_no_onto_prefers_local_when_origin_stale() {
    let (rig, _, _, local) = rebase_rig(true);
    let spy = rig.spy();
    let stderr = Shared::default();
    let results = rig.run_with(&spy, &stderr, |ctx| rebase(ctx, &["work/A_1".to_string()], None, Some("me"))).unwrap();
    assert_eq!((results[0].outcome, results[0].base.as_deref()), ("rebased", Some("release")));
    assert!(spy.did(&["rebase", "release"]) && !spy.did(&["rebase", "origin/release"]));
    assert_eq!(rig.sha(&rig.slot_dir("work/A_1"), "HEAD"), local.unwrap());
    let text = String::from_utf8(stderr.0.borrow().clone()).unwrap();
    assert!(text.contains("release") && text.contains("origin/release") && text.contains("work/A_1"), "{text}");
}

/// Python `test_real_git_rebase_no_onto_diverged_prefers_local_and_reports_two_counts`.
#[test]
fn rebase_no_onto_diverged_prefers_local_and_reports_counts() {
    let (rig, origin, bare, _) = rebase_rig(false);
    rig.push_local_only(&bare, "release", "r1");
    let local = rig.push_local_only(&bare, "release", "r2");
    rig.git(&origin, &["checkout", "-q", "release"]);
    let origin_tip = rig.commit(&origin, "R1_ORIGIN.txt", "origin-only");
    assert_ne!(origin_tip, local);
    let spy = rig.spy();
    let stderr = Shared::default();
    let results = rig.run_with(&spy, &stderr, |ctx| rebase(ctx, &["work/A_1".to_string()], None, Some("me"))).unwrap();
    assert_eq!((results[0].outcome, results[0].base.as_deref()), ("rebased", Some("release")));
    assert!(spy.did(&["rebase", "release"]) && !spy.did(&["rebase", "origin/release"]));
    assert_eq!(rig.sha(&rig.slot_dir("work/A_1"), "HEAD"), local);
    let counts = spy.calls.borrow().iter().filter(|call| call.starts_with(&["rev-list".to_string(), "--left-right".to_string(), "--count".to_string()])).count();
    assert_eq!(counts, 1);
    let text = String::from_utf8(stderr.0.borrow().clone()).unwrap();
    assert!(text.contains("origin 전용 1커밋") && text.contains("로컬 전용 2커밋"), "{text}");
}

/// Python `test_real_git_rebase_onto_replaces_parent_record`.
#[test]
fn rebase_onto_replaces_parent_record() {
    let rig = Rig::new();
    let (_, bare, dir) = rig.family_slot("release", Some("job"), false, true);
    let results = rig.run(|ctx| rebase(ctx, &["work/A_1".to_string()], Some("main"), Some("job"))).unwrap();
    assert_eq!((results[0].outcome, results[0].base.as_deref()), ("rebased", Some("main")), "{:?}", results[0].reason);
    let runner = RealGit::new(&rig.env).unwrap();
    let record = read_branch_parent(&rig.slot_git(&runner, &dir), "A_1").unwrap().unwrap();
    assert_eq!((record.name.as_str(), record.fork), ("main", Some(rig.sha(&bare, "main"))));
}

/// Python `test_real_git_refresh_no_onto_does_not_rewind_readonly_slot_past_recorded_base`.
#[test]
fn refresh_does_not_rewind_readonly_slot_past_recorded_base() {
    let rig = Rig::new();
    let (_, bare, _) = rig.family_slot("release", None, true, false);
    let origin_r0 = rig.sha(&bare, "refs/remotes/origin/release");
    let base = |rig: &Rig| rig.run(|ctx| list_leases(&ctx.home)).unwrap()[0].git.clone().unwrap().get("base").cloned().unwrap();
    let expect = |commit: &str| format!(r#"{{"branch": "release", "commit": "{commit}"}}"#);
    assert_eq!(dumps(&base(&rig), JsonLayout::OneLine), expect(&origin_r0));
    let local = rig.push_local_only(&bare, "release", "r1");
    assert_eq!(rig.run(|ctx| refresh(ctx, "work/A_1", Some("release"))).unwrap(), ("release".to_string(), local.clone()));
    assert_eq!(dumps(&base(&rig), JsonLayout::OneLine), expect(&local));
    let (_, head) = rig.run(|ctx| refresh(ctx, "work/A_1", None)).unwrap();
    assert_eq!(head, local, "기록 base 보다 뒤로 감겼다");
    assert_eq!(dumps(&base(&rig), JsonLayout::OneLine), expect(&local));
}

// ── dev·sync ──

/// 슬롯 자리의 일반 저장소(submodule 들). Python 시험과 같이 공용 저장소 없이 `work/A_1` 에 바로 만든다.
fn submodule_super(rig: &Rig, subs: &[(&str, &Path)]) -> PathBuf {
    let slot = rig.slot_dir("work/A_1");
    rig.init_repo(&slot);
    for (path, origin) in subs {
        rig.git(&slot, &["submodule", "add", "-q", &display(origin), path]);
    }
    rig.git(&slot, &["commit", "-q", "-m", "add submodules"]);
    slot
}

fn sub_origin(rig: &Rig, name: &str) -> (PathBuf, String) {
    let origin = rig.init_repo(&rig.root.join(format!("{name}-origin")));
    let first = rig.commit(&origin, "v.txt", "v1");
    rig.commit(&origin, "v.txt", "v2");
    (origin, first)
}

/// Python `test_real_git_dev_and_sync_selective`.
#[test]
fn dev_and_sync_selective() {
    let rig = Rig::new();
    let (consume, consume_first) = sub_origin(&rig, "consume");
    let (developed, _) = sub_origin(&rig, "dev");
    let slot = submodule_super(&rig, &[("vendor/consume", &consume), ("libs/dev", &developed)]);
    assert_eq!(rig.run(|ctx| dev(ctx, "work/A_1", "libs/dev", "mywork")).unwrap().0, 0);
    assert_eq!(rig.git(&slot.join("libs/dev"), &["symbolic-ref", "--short", "HEAD"]), "mywork");
    rig.git(&slot.join("vendor/consume"), &["checkout", "-q", &consume_first]);
    let super_head = rig.git(&slot, &["symbolic-ref", "HEAD"]);
    rig.run(|ctx| sync(ctx, "work/A_1")).unwrap();
    assert_eq!(rig.git(&slot, &["symbolic-ref", "HEAD"]), super_head, "sync 는 브랜치를 바꾸지 않는다");
    assert_ne!(rig.sha(&slot.join("vendor/consume"), "HEAD"), consume_first, "detached consume 이 pin 으로 돌아오지 않았다");
    assert_eq!(rig.git(&slot.join("libs/dev"), &["symbolic-ref", "--short", "HEAD"]), "mywork", "on-branch dev 를 sync 가 바꿨다");
}

/// Python `test_real_git_dev_existing_branch_switches`.
#[test]
fn dev_existing_branch_switches() {
    let rig = Rig::new();
    let (origin, _) = sub_origin(&rig, "sub");
    let slot = submodule_super(&rig, &[("vendor/sub", &origin)]);
    for branch in ["b1", "b2"] {
        assert_eq!(rig.run(|ctx| dev(ctx, "work/A_1", "vendor/sub", branch)).unwrap().0, 0);
    }
    assert_eq!(rig.git(&slot.join("vendor/sub"), &["symbolic-ref", "--short", "HEAD"]), "b2");
    assert_eq!(rig.run(|ctx| dev(ctx, "work/A_1", "vendor/sub", "b1")).unwrap().0, 0);
    assert_eq!(rig.git(&slot.join("vendor/sub"), &["symbolic-ref", "--short", "HEAD"]), "b1");
}

// ── 브랜치 판정 (Python test_pm_config_worktree_remove.py `family`) ──

/// Python `family` — 보호 브랜치 release, 슬롯 A_1 을 작업 브랜치 A_1 에.
fn judge_rig() -> (Rig, PathBuf) {
    let rig = Rig::new();
    rig.areas("A", "release");
    let bare = rig.plain_bare("A");
    rig.create("A", "main");
    rig.seat("work/A_1", "A_1", "main");
    (rig, bare)
}

fn judge(rig: &Rig, git: &dyn GitRunner, bare: &Path, branch: &str, acks: &[&str]) -> pm_infra::branch_store::BranchDeletion {
    let acked: BTreeSet<String> = acks.iter().map(|ack| ack.to_string()).collect();
    rig.run(|ctx| delete_branch_by_rule(&ctx.home, &SlotGit::new(git, &rig.env, bare).unwrap(), branch, "A", &acked)).unwrap()
}

/// Python `test_real_judge_protected_branch_preserved`·`…_shared_default_branch_preserved_even_from_worktree_runner`·
/// `…_branch_with_children_preserved`·`…_branch_without_parent_record_preserved`·`…_parent_branch_gone_preserved`.
#[test]
fn judge_preserving_reasons() {
    let (rig, bare) = judge_rig();
    let runner = RealGit::new(&rig.env).unwrap();
    rig.side_branch(&bare, "release", "main", None);
    let protected = judge(&rig, &runner, &bare, "release", &[]);
    assert_eq!((protected.action.as_str(), protected.reason.as_str()), (BRANCH_PRESERVED, BRANCH_REASON_PROTECTED));
    rig.side_branch(&bare, "child", "A_1", None);
    let children = judge(&rig, &runner, &bare, "A_1", &[]);
    assert_eq!((children.reason.as_str(), children.children.clone()), (BRANCH_REASON_CHILDREN, vec!["child".to_string()]));
    rig.git(&bare, &["branch", "loose", "main"]);
    assert_eq!(judge(&rig, &runner, &bare, "loose", &[]).reason, BRANCH_REASON_NO_PARENT);
    rig.git(&bare, &["branch", "orphaned", "main"]);
    record_branch_parent(&rig.slot_git(&runner, &bare), "orphaned", "gone-parent", &rig.sha(&bare, "main")).unwrap();
    let gone = judge(&rig, &runner, &bare, "orphaned", &[]);
    assert_eq!((gone.reason.as_str(), gone.parent.as_deref()), (BRANCH_REASON_PARENT_GONE, Some("gone-parent")));
    for branch in ["release", "A_1", "loose", "orphaned"] {
        assert!(rig.branch_exists(&bare, branch));
    }
    rig.areas("A", "release");
    std::fs::write(rig.run(|ctx| pm_infra::paths::areas_file(&ctx.home)).unwrap(), "| repo | git | base | protected |\n|---|---|---|---|\n| A | x.git | main | none-such |\n").unwrap();
    assert_eq!(shared_default_branch(&rig.slot_git(&runner, &rig.slot_dir("work/A_1"))).unwrap(), "main", "작업 폴더에서 읽어도 공용 기본 브랜치");
    let default = judge(&rig, &runner, &bare, "main", &[]);
    assert_eq!((default.action.as_str(), default.reason.as_str()), (BRANCH_PRESERVED, BRANCH_REASON_DEFAULT));
    assert!(rig.branch_exists(&bare, "main"));
}

/// Python `test_real_judge_merged_branch_deleted_with_its_parent_record`·`…_unmerged_without_ack_preserved_with_commits_and_origin_state`·
/// `…_unmerged_with_branch_ack_deleted`.
#[test]
fn judge_merged_unmerged_and_acked() {
    let (rig, bare) = judge_rig();
    let runner = RealGit::new(&rig.env).unwrap();
    rig.side_branch(&bare, "done", "main", None);
    let merged = judge(&rig, &runner, &bare, "done", &[]);
    assert_eq!((merged.action.as_str(), merged.reason.as_str(), merged.parent_ref.as_deref()), (BRANCH_DELETED, BRANCH_REASON_MERGED, Some("main")));
    assert!(!rig.branch_exists(&bare, "done"));
    assert_eq!(read_branch_parent(&rig.slot_git(&runner, &bare), "done").unwrap(), None);
    let tip = rig.side_branch(&bare, "feat", "main", Some("feat work"));
    let line = rig.git(&bare, &["log", "--format=%h %s", "-1", &tip]);
    let kept = judge(&rig, &runner, &bare, "feat", &[]);
    assert_eq!((kept.reason.as_str(), kept.unmerged_commits.clone(), kept.origin.as_deref()), (BRANCH_REASON_UNMERGED, vec![line], Some(ORIGIN_NO_BRANCH)));
    rig.git(&bare, &["update-ref", "refs/remotes/origin/feat", &tip]);
    assert_eq!(judge(&rig, &runner, &bare, "feat", &[]).origin.as_deref(), Some(ORIGIN_CONTAINS_TIP));
    rig.git(&bare, &["update-ref", "refs/remotes/origin/feat", &rig.sha(&bare, "main")]);
    assert_eq!(judge(&rig, &runner, &bare, "feat", &[]).origin.as_deref(), Some(ORIGIN_MISSING_TIP));
    assert_eq!(judge(&rig, &runner, &bare, "feat", &["work/A_1"]).action, BRANCH_PRESERVED);
    let acked = judge(&rig, &runner, &bare, "feat", &["feat"]);
    assert_eq!((acked.action.as_str(), acked.reason.as_str(), acked.unmerged_commits.len()), (BRANCH_DELETED, BRANCH_REASON_ACKED, 1));
    assert!(!rig.branch_exists(&bare, "feat"));
}

/// Python `test_real_judge_tip_moved_after_judgement_preserved`·`…_delete_refused_by_git_preserved_with_output`.
#[test]
fn judge_tip_moved_and_delete_refused() {
    let (rig, bare) = judge_rig();
    let runner = RealGit::new(&rig.env).unwrap();
    let judged = rig.side_branch(&bare, "feat", "main", None);
    let later = rig.new_commit(&bare, "main", "arrived after judgement");
    let reads = RefCell::new(0);
    let racing = rig.spy_with(|args, _| {
        if args.starts_with(&["rev-parse", "--verify", "--quiet"]) {
            *reads.borrow_mut() += 1;
            if *reads.borrow() == 2 {
                rig.git(&bare, &["update-ref", "refs/heads/feat", &later]);
            }
        }
    });
    let moved = judge(&rig, &racing, &bare, "feat", &[]);
    assert_eq!((moved.action.as_str(), moved.reason.as_str()), (BRANCH_PRESERVED, BRANCH_REASON_TIP_MOVED));
    let detail = moved.detail.unwrap_or_default();
    assert!(detail.contains(&judged) && detail.contains(&later), "{detail}");
    assert_eq!(rig.sha(&bare, "refs/heads/feat"), later);
    let refused = judge(&rig, &runner, &bare, "A_1", &[]);
    assert_eq!((refused.action.as_str(), refused.reason.as_str()), (BRANCH_PRESERVED, BRANCH_REASON_DELETE_REFUSED));
    let detail = refused.detail.unwrap_or_default();
    assert!(detail.starts_with("rc=") && detail.contains("A_1"), "{detail}");
    assert!(rig.branch_exists(&bare, "A_1"));
}

// ── 지우기·다시 만들기 (Python test_pm_config_worktree_remove.py) ──

/// Python `pool` — 보호 브랜치 main, 슬롯 A_1·A_2 를 작업 브랜치 A_1·A_2 에, A_1 에 안 합쳐진 커밋 하나.
fn pool_rig() -> (Rig, PathBuf) {
    let rig = Rig::new();
    rig.areas("A", "main");
    let bare = rig.plain_bare("A");
    rig.create("A", "main");
    rig.create("A", "main");
    rig.seat("work/A_1", "A_1", "main");
    rig.seat("work/A_2", "A_2", "main");
    rig.commit(&rig.slot_dir("work/A_1"), "wip.txt", "wip.txt");
    (rig, bare)
}

fn preserved(rig: &Rig, bare: &Path, branch: &str) -> [Option<String>; 3] {
    [BRANCH_SLOT_KEY, BRANCH_PRESERVED_AT_KEY, BRANCH_PRESERVED_REASON_KEY].map(|key| rig.config(bare, &format!("branch.{branch}.{key}")))
}

fn slot_name_refs(rig: &Rig, bare: &Path) -> String {
    rig.git(bare, &["for-each-ref", "--format=%(refname:short)", "refs/heads/A_*"])
}

/// Python `test_real_git_manual_worktree_remove_leaves_dangling_records_skips_number`.
#[test]
fn manual_worktree_remove_skips_number() {
    let rig = Rig::new();
    let bare = rig.plain_bare("A");
    rig.create("A", "main");
    rig.create("A", "main");
    rig.git(&bare, &["worktree", "remove", &display(&rig.slot_dir("work/A_1")), "--force"]);
    assert_eq!(rig.create("A", "main"), "work/A_3");
}

/// Python `test_real_git_remove_slot_records_slot_time_and_reason_of_preserved_branches`.
#[test]
fn remove_slot_records_slot_time_and_reason() {
    let (rig, bare) = pool_rig();
    for key in [BRANCH_PARENT_KEY, "pm-fork"] {
        rig.git(&bare, &["config", "--unset", &format!("branch.A_2.{key}")]);
    }
    for (slot, branch, reason) in [("work/A_1", "A_1", BRANCH_REASON_UNMERGED), ("work/A_2", "A_2", BRANCH_REASON_NO_PARENT)] {
        let result = rig.run(|ctx| remove_slot(ctx, slot, false, &no_acks())).unwrap().unwrap();
        assert_eq!(result.branch_deletion.unwrap().reason, reason);
        assert_eq!(preserved(&rig, &bare, branch), [Some(slot.to_string()), Some("2026-12-10T00:00:00+00:00".to_string()), Some(reason.to_string())]);
    }
}

/// Python `test_real_git_remove_slot_records_every_preserved_reason`(실제 판정으로 만들 수 있는 사유: 자식·부모 사라짐)와
/// `test_real_git_remove_slot_does_not_record_protected_or_default_branch`(보호). Python 은 판정을 바꿔 끼워 사유마다 돌렸다.
#[test]
fn remove_slot_records_only_recordable_reasons() {
    let (rig, bare) = pool_rig();
    rig.side_branch(&bare, "kid", "A_2", None);
    let children = rig.run(|ctx| remove_slot(ctx, "work/A_2", false, &no_acks())).unwrap().unwrap().branch_deletion.unwrap();
    assert_eq!(children.reason, BRANCH_REASON_CHILDREN);
    assert_eq!(preserved(&rig, &bare, "A_2")[2].as_deref(), Some(BRANCH_REASON_CHILDREN));
    let runner = RealGit::new(&rig.env).unwrap();
    record_branch_parent(&rig.slot_git(&runner, &bare), "A_1", "gone-parent", &rig.sha(&bare, "main")).unwrap();
    let gone = rig.run(|ctx| remove_slot(ctx, "work/A_1", false, &no_acks())).unwrap().unwrap().branch_deletion.unwrap();
    assert_eq!(gone.reason, BRANCH_REASON_PARENT_GONE);
    assert_eq!(preserved(&rig, &bare, "A_1")[0].as_deref(), Some("work/A_1"));
    rig.create("A", "main");
    rig.seat("work/A_1", "keepme", "main");
    rig.areas("A", "keepme");
    let protected = rig.run(|ctx| remove_slot(ctx, "work/A_1", false, &no_acks())).unwrap().unwrap().branch_deletion.unwrap();
    assert_eq!((protected.action.as_str(), protected.reason.as_str()), (BRANCH_PRESERVED, BRANCH_REASON_PROTECTED));
    assert_eq!(preserved(&rig, &bare, "keepme"), [None, None, None]);
    assert!(rig.branch_exists(&bare, "keepme"));
}

/// Python `test_real_git_switch_back_into_a_slot_clears_the_preserved_record`·`test_real_git_branch_resume_preserved_unmerged_no_reset`.
#[test]
fn switch_back_resumes_preserved_branch_and_clears_record() {
    let (rig, bare) = pool_rig();
    let tip = rig.sha(&rig.slot_dir("work/A_1"), "HEAD");
    rig.run(|ctx| remove_slot(ctx, "work/A_1", false, &no_acks())).unwrap();
    assert!(!rig.slot_dir("work/A_1").exists());
    let rows = rig.run(preserved_branches).unwrap();
    assert_eq!(rows.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(), ["A_1"]);
    rig.run(|ctx| alloc(ctx, "A", "t1", None)).unwrap();
    let switched = rig.run(|ctx| switch(ctx, "work/A_2", "A_1")).unwrap();
    assert_eq!(switched.branch, "A_1");
    let resumed = rig.slot_dir("work/A_2");
    assert_eq!(rig.sha(&resumed, "HEAD"), tip, "보존 커밋을 잃었다");
    assert_eq!(rig.sha(&bare, "refs/heads/A_1"), tip);
    assert_eq!(std::fs::read_to_string(resumed.join("wip.txt")).unwrap(), "wip.txt\n");
    assert_eq!(rig.run(|ctx| current_branch(ctx, "work/A_2")).unwrap().as_deref(), Some("A_1"));
    assert_eq!(preserved(&rig, &bare, "A_1"), [None, None, None]);
    let runner = RealGit::new(&rig.env).unwrap();
    assert_eq!(read_branch_parent(&rig.slot_git(&runner, &bare), "A_1").unwrap().unwrap().name, "main");
    assert!(rig.run(preserved_branches).unwrap().is_empty());
}

/// Python `test_real_git_preserved_branches_rows_parent_and_unmerged_count`·`…_damaged_record_raises`.
#[test]
fn preserved_branches_rows_and_damaged_record() {
    let (rig, bare) = judge_rig();
    let runner = RealGit::new(&rig.env).unwrap();
    let git = rig.slot_git(&runner, &bare);
    let tip = rig.side_branch(&bare, "feat", "main", Some("one"));
    let two = rig.new_commit(&bare, &tip, "two");
    rig.git(&bare, &["update-ref", "refs/heads/feat", &two]);
    rig.git(&bare, &["branch", "loose", "main"]);
    rig.git(&bare, &["branch", "orphaned", "main"]);
    record_branch_parent(&git, "orphaned", "gone-parent", &rig.sha(&bare, "main")).unwrap();
    for (name, slot, reason) in [("orphaned", "work/A_9", "parent-gone"), ("feat", "work/A_7", "unmerged"), ("loose", "work/A_8", "no-parent")] {
        record_preserved_branch(&git, &FixedClock, name, slot, reason).unwrap();
    }
    let rows = rig.run(preserved_branches).unwrap();
    let seen: Vec<_> = rows.iter().map(|row| (row.name.as_str(), row.slot.as_str(), row.reason.as_str(), row.parent.as_deref(), row.unmerged)).collect();
    assert_eq!(
        seen,
        [("feat", "work/A_7", "unmerged", Some("main"), Some(2)), ("loose", "work/A_8", "no-parent", None, None), ("orphaned", "work/A_9", "parent-gone", Some("gone-parent"), None)]
    );
    assert!(rows.iter().all(|row| row.repo == "A"));
    rig.git(&bare, &["branch", "half", "main"]);
    rig.git(&bare, &["config", "branch.half.pm-slot", "work/A_3"]);
    assert!(rig.run(preserved_branches).unwrap_err().to_string().contains("보존 기록 손상"));
    rig.git(&bare, &["config", "--unset", "branch.half.pm-slot"]);
    record_preserved_branch(&git, &FixedClock, "ghost", "work/A_4", "unmerged").unwrap();
    assert!(rig.run(preserved_branches).unwrap_err().to_string().contains("'ghost' 가 없다"));
}

/// Python `test_real_git_recreate_after_task_branch_release_remove`.
#[test]
fn recreate_after_task_branch_release_remove() {
    let rig = Rig::new();
    let bare = rig.plain_bare("A");
    let request = CreateSlot { repo: "A", base: "main", owner_task: Some("t1"), readonly: false, folders: None };
    let lease = rig.run(|ctx| create_slot(ctx, &request)).unwrap();
    assert_eq!((lease.slot.as_str(), slot_name_refs(&rig, &bare).as_str()), ("work/A_1", ""));
    rig.run(|ctx| create_task_branch(ctx, "work/A_1", "task/x", "main", "t1")).unwrap();
    assert_eq!(rig.run(|ctx| current_branch(ctx, "work/A_1")).unwrap().as_deref(), Some("task/x"));
    rig.run(|ctx| release(ctx, "work/A_1", Some("t1"))).unwrap();
    let result = rig.run(|ctx| remove_slot(ctx, "work/A_1", false, &no_acks())).unwrap().unwrap();
    assert_eq!((result.branch.as_deref(), result.branch_deletion.unwrap().action.as_str()), (Some("task/x"), BRANCH_DELETED));
    assert!(!rig.branch_exists(&bare, "task/x"));
    assert_eq!(rig.git_code(&bare, &["config", "--get-regexp", r"^branch\.task/x\."]), 1);
    assert_eq!(rig.create("A", "main"), "work/A_1");
    assert_eq!(slot_name_refs(&rig, &bare), "");
}

/// Python `test_real_git_recreate_keeps_preserved_unmerged_branch_and_record`.
#[test]
fn recreate_keeps_preserved_unmerged_branch_and_record() {
    let rig = Rig::new();
    let bare = rig.plain_bare("A");
    rig.create("A", "main");
    rig.seat("work/A_1", "task/keep", "main");
    let tip = rig.commit(&rig.slot_dir("work/A_1"), "wip.txt", "unmerged work");
    let result = rig.run(|ctx| remove_slot(ctx, "work/A_1", false, &no_acks())).unwrap().unwrap();
    assert_eq!(result.branch_deletion.unwrap().reason, BRANCH_REASON_UNMERGED);
    assert_eq!(preserved(&rig, &bare, "task/keep")[0].as_deref(), Some("work/A_1"));
    assert_eq!(rig.create("A", "main"), "work/A_1");
    assert_eq!(rig.sha(&bare, "refs/heads/task/keep"), tip);
    assert_eq!(preserved(&rig, &bare, "task/keep")[0].as_deref(), Some("work/A_1"));
    assert_eq!(rig.run(|ctx| current_branch(ctx, "work/A_1")).unwrap(), None);
    assert_eq!(slot_name_refs(&rig, &bare), "");
}

/// Python `submodule_slot` — submodule `sub` 를 받은 슬롯 A_1(작업 브랜치 task/sub).
fn submodule_slot_rig() -> (Rig, PathBuf, PathBuf) {
    let rig = Rig::new();
    rig.areas("A", "main");
    let sub = rig.init_repo(&rig.root.join("A-sub"));
    let origin = rig.init_repo(&rig.root.join("A-origin"));
    rig.git(&origin, &["submodule", "add", "-q", &display(&sub), "sub"]);
    rig.git(&origin, &["commit", "-q", "-m", "add sub"]);
    let bare = rig.home.join(".repos/A.git");
    std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
    rig.git(&rig.root, &["clone", "--bare", "-q", &display(&origin), &display(&bare)]);
    rig.create("A", "main");
    rig.seat("work/A_1", "task/sub", "main");
    let dir = rig.slot_dir("work/A_1");
    rig.git(&dir, &["submodule", "update", "--init", "-q"]);
    assert!(dir.join("sub/README.md").is_file());
    (rig, bare, dir)
}

/// Python `test_real_git_remove_clean_slot_with_submodule_succeeds`.
#[test]
fn remove_clean_slot_with_submodule_succeeds() {
    let (rig, bare, dir) = submodule_slot_rig();
    assert_ne!(rig.git_code(&bare, &["worktree", "remove", &display(&dir)]), 0, "--force 없이도 지워지면 전제가 깨진다");
    assert!(dir.is_dir());
    let result = rig.run(|ctx| remove_slot(ctx, "work/A_1", false, &no_acks())).unwrap().unwrap();
    assert!(!dir.exists());
    assert!(rig.run(|ctx| list_leases(&ctx.home)).unwrap().is_empty());
    assert_eq!(result.branch_deletion.unwrap().action, BRANCH_DELETED);
}

/// Python `test_real_git_remove_refuses_untracked_file_inside_submodule`.
#[test]
fn remove_refuses_untracked_file_inside_submodule() {
    let (rig, _, dir) = submodule_slot_rig();
    std::fs::write(dir.join("sub/new.txt"), "wip\n").unwrap();
    for force in [false, true] {
        let refusal = rig.run(|ctx| remove_slot(ctx, "work/A_1", force, &no_acks())).unwrap_err();
        let refusal = refusal.refusal().unwrap();
        assert_eq!(refusal.type_name(), "RemoveRefused");
        assert!(refusal.to_string().contains("dirty"), "{refusal}");
    }
    assert_eq!(std::fs::read_to_string(dir.join("sub/new.txt")).unwrap(), "wip\n");
    assert_eq!(rig.run(|ctx| list_leases(&ctx.home)).unwrap()[0].slot, "work/A_1");
}

/// Python `test_real_git_remove_slot_with_readonly_leftovers_succeeds`(읽기 전용 폴더, Unix).
#[cfg(unix)]
#[test]
fn remove_slot_with_readonly_leftovers_succeeds() {
    use std::os::unix::fs::PermissionsExt;
    let rig = Rig::new();
    let bare = rig.plain_bare("A");
    rig.create("A", "main");
    let dir = rig.slot_dir("work/A_1");
    let locked = dir.join("sub");
    std::fs::create_dir_all(&locked).unwrap();
    std::fs::write(locked.join("file.txt"), "x\n").unwrap();
    rig.git(&dir, &["add", "-A"]);
    rig.git(&dir, &["commit", "-q", "-m", "readonly leftover"]);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
    let result = rig.run(|ctx| remove_slot(ctx, "work/A_1", false, &no_acks()));
    if locked.exists() {
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert!(result.unwrap().unwrap().tree_cleaned, "잔재 정리를 보고하지 않았다");
    assert!(!dir.exists());
    assert!(rig.run(|ctx| list_leases(&ctx.home)).unwrap().is_empty());
    assert!(!rig.git(&bare, &["worktree", "list", "--porcelain"]).contains(&display(&dir)));
}

// ── 새 task 슬롯 (Python test_pm_config_worktree_remove.py) ──

/// Python `test_detached_task_tree_stop_names_task_branch_command` 의 이 티켓 몫: task 명의로 만든 슬롯은 그 task 의 leased 이고
/// 브랜치 없이(분리 HEAD) 시작하며 공용 저장소에 슬롯 이름 브랜치를 만들지 않는다. 그 슬롯에서 task 실행 명령이 멈추며 내는 안내는
/// pm-cli `task_args`(앞 티켓) 몫이다.
#[test]
fn create_slot_owner_task_starts_detached_without_branch() {
    let rig = Rig::new();
    let bare = rig.plain_bare("A");
    let request = CreateSlot { repo: "A", base: "main", owner_task: Some("t4"), readonly: false, folders: None };
    let lease = rig.run(|ctx| create_slot(ctx, &request)).unwrap();
    assert_eq!((lease.slot.as_str(), lease.state.as_str(), lease.session.as_str()), ("work/A_1", "leased", "t4"));
    assert_eq!(rig.run(|ctx| current_branch(ctx, "work/A_1")).unwrap(), None);
    assert_eq!(slot_name_refs(&rig, &bare), "");
}

// ── 폴더 지정 슬롯 (Python test_worktree_sparse_folders.py) ──

/// Python `_ORIGIN_FILES` — 폴더 `a`(하위 `a/sub`)·`b`·`c`(하위 `c/deep`)·한글 폴더와 최상위 파일 하나.
const ORIGIN_FILES: [(&str, &str); 7] =
    [("R.md", "root\n"), ("a/x", "x\n"), ("a/sub/z", "z\n"), ("b/y", "y\n"), ("c/deep/f", "f\n"), ("c/top", "top\n"), ("한글/h", "h\n")];
/// Python `_INVALID_FOLDERS` — 없는 폴더·파일·submodule·루트 밖·절대경로·역슬래시·빈 항목·점 하나·빈 조각.
const INVALID_FOLDERS: [&str; 12] = ["nope", "R.md", "sub", "../x", "/a", "a\\b", "", ".", "a//b", "a/../b", "C:/a", "a\0b"];

impl Rig {
    /// Python `_make_origin`(`with_submodules` 면 `_make_origin_with_submodules`: `a/subm`·`c/subm`·`rootsub`).
    fn folder_origin(&self, with_submodules: bool) -> PathBuf {
        let sub = self.root.join("sub-origin");
        if with_submodules {
            std::fs::create_dir_all(&sub).unwrap();
            self.git(&sub, &["init", "-q"]);
            self.git(&sub, &["symbolic-ref", "HEAD", "refs/heads/main"]);
            self.commit(&sub, "lib.txt", "lib");
        }
        let origin = self.root.join("A-origin");
        std::fs::create_dir_all(&origin).unwrap();
        self.git(&origin, &["init", "-q"]);
        self.git(&origin, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        for (relative, text) in ORIGIN_FILES {
            let path = origin.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        self.git(&origin, &["add", "-A"]);
        self.git(&origin, &["commit", "-q", "-m", "tree"]);
        if with_submodules {
            for path in ["a/subm", "c/subm", "rootsub"] {
                self.git(&origin, &["submodule", "add", "-q", &display(&sub), path]);
            }
            self.git(&origin, &["commit", "-q", "-m", "submodules"]);
        }
        origin
    }

    /// Python `_make_bare` — `clone --bare`, origin 받기 설정, 받기.
    fn folder_bare(&self, origin: &Path) -> PathBuf {
        let bare = self.home.join(".repos/A.git");
        std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
        self.git(&self.root, &["clone", "--bare", "-q", &display(origin), &display(&bare)]);
        self.git(&bare, &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
        self.git(&bare, &["fetch", "-q", "origin"]);
        bare
    }

    fn create_folders(&self, folders: Option<&[&str]>, owner_task: Option<&str>) -> String {
        let folders: Option<Vec<String>> = folders.map(|folders| folders.iter().map(|folder| folder.to_string()).collect());
        let request = CreateSlot { repo: "A", base: "main", owner_task, readonly: false, folders: folders.as_deref() };
        self.run(|ctx| create_slot(ctx, &request)).unwrap_or_else(|error| panic!("{error}")).slot
    }

    fn alloc_folders(&self, owner_task: &str, folders: Option<&[&str]>) -> Result<pm_core::worktree_records::Lease, pm_infra::worktree_pool::SlotOpError> {
        let folders: Option<Vec<String>> = folders.map(|folders| folders.iter().map(|folder| folder.to_string()).collect());
        self.run(|ctx| alloc(ctx, "A", owner_task, folders.as_deref()))
    }

    /// Python `_tags` — `ls-files -t -z` 의 경로 → 태그(`H` 꺼냄, `S` 폴더 제한으로 꺼내지 않음).
    fn tags(&self, dir: &Path) -> Vec<(String, char)> {
        self.git(dir, &["ls-files", "-t", "-z"]).split('\0').filter(|record| !record.is_empty()).map(|record| (record[2..].to_string(), record.chars().next().unwrap())).collect()
    }

    fn tag(&self, dir: &Path, path: &str) -> Option<char> {
        self.tags(dir).into_iter().find(|(name, _)| name == path).map(|(_, tag)| tag)
    }

    /// 슬롯 하나의 submodule 상태 (경로, kind, warning, dirty).
    fn submodule_rows(&self, slot: &str) -> Vec<(String, String, bool, bool)> {
        let rows = self.run(|ctx| status(ctx, None, Some(slot))).unwrap();
        let Some(JValue::Arr(subs)) = rows[0].get("submodules") else { panic!("submodules 가 없다") };
        subs.iter()
            .map(|sub| {
                let text = |key: &str| sub.get(key).and_then(JValue::as_str).unwrap().to_string();
                let flag = |key: &str| sub.get(key) == Some(&JValue::Bool(true));
                (text("path"), text("kind"), flag("warning"), flag("dirty"))
            })
            .collect()
    }

    fn submodule_row(&self, slot: &str, path: &str) -> Option<(String, bool, bool)> {
        self.submodule_rows(slot).into_iter().find(|row| row.0 == path).map(|(_, kind, warning, dirty)| (kind, warning, dirty))
    }

    fn lease_row(&self, slot: &str) -> pm_core::worktree_records::Lease {
        self.run(|ctx| list_leases(&ctx.home)).unwrap().into_iter().find(|lease| lease.slot == slot).unwrap()
    }

    fn leases_bytes(&self) -> Option<Vec<u8>> {
        std::fs::read(self.home.join(".project_manager/.local/worktree-leases.json")).ok()
    }
}

/// Python `_worktree_config_files` — 공용 저장소와 슬롯별 관리 폴더의 `config.worktree` 가운데 있는 것.
fn worktree_config_files(bare: &Path) -> Vec<PathBuf> {
    let mut candidates = vec![bare.join("config.worktree")];
    if let Ok(entries) = std::fs::read_dir(bare.join("worktrees")) {
        candidates.extend(entries.map(|entry| entry.unwrap().path().join("config.worktree")));
    }
    candidates.into_iter().filter(|path| path.exists()).collect()
}

/// Python `_assert_shared_config_untouched`.
fn assert_shared_config_untouched(rig: &Rig, bare: &Path, baseline: &[u8]) {
    assert_eq!(std::fs::read(bare.join("config")).unwrap(), baseline, "공용 config 가 바뀌었다");
    assert_eq!(rig.git_code(bare, &["config", "--get", "extensions.worktreeConfig"]), 1);
    assert_eq!(worktree_config_files(bare), Vec::<PathBuf>::new(), "config.worktree 가 생겼다");
}

fn folders_refusal(error: pm_infra::worktree_pool::SlotOpError) -> String {
    match error.refusal() {
        Some(SlotRefusal::Folders(refused)) => refused.to_string(),
        _ => panic!("폴더 거절이 아니다: {error}"),
    }
}

/// Python `test_create_slot_with_folders_checks_out_only_the_cone`·`test_create_slot_with_folders_makes_no_branch`: 최상위 파일과
/// `a/**` 만 꺼내고 나머지는 추적(S)으로 남는다. 브랜치·`branch.*` 설정을 만들지 않고, 폴더 밖 파일도 커밋에서 빠지지 않는다.
#[test]
fn create_slot_with_folders_checks_out_only_the_cone() {
    let rig = Rig::new();
    let bare = rig.folder_bare(&rig.folder_origin(false));
    let config_before = rig.git_code(&bare, &["config", "--get-regexp", r"^branch\."]);
    let slot = rig.create_folders(Some(&["a"]), None);
    let dir = rig.slot_dir(&slot);
    for relative in ["R.md", "a/x", "a/sub/z"] {
        assert!(dir.join(relative).is_file(), "{relative}");
    }
    for relative in ["b/y", "c/deep/f", "c/top"] {
        assert!(!dir.join(relative).exists(), "{relative}");
    }
    assert_eq!((rig.tag(&dir, "b/y"), rig.tag(&dir, "c/deep/f"), rig.tag(&dir, "a/x")), (Some('S'), Some('S'), Some('H')));
    assert_eq!(rig.git(&dir, &["status", "--porcelain"]), "");
    assert_eq!(rig.git(&dir, &["sparse-checkout", "list"]), "a");
    assert_ne!(rig.git_code(&dir, &["symbolic-ref", "-q", "HEAD"]), 0);
    assert_eq!(rig.git(&bare, &["for-each-ref", "--format=%(refname:short)", "refs/heads/A_*"]), "");
    assert_eq!(rig.git_code(&bare, &["config", "--get-regexp", r"^branch\."]), config_before);
    std::fs::write(dir.join("a/new.txt"), "new\n").unwrap();
    rig.git(&dir, &["add", "a/new.txt"]);
    rig.git(&dir, &["commit", "-q", "-m", "slot work"]);
    let committed = rig.git(&dir, &["ls-tree", "-r", "--name-only", "HEAD"]);
    for path in ["b/y", "c/deep/f", "c/top", "a/new.txt"] {
        assert!(committed.lines().any(|line| line == path), "{path}");
    }
}

/// Python `test_alloc_with_folders_restricts_an_idle_full_slot`·`test_alloc_without_folders_restores_the_full_checkout`: 폴더를 주면
/// 그 cone 만 남고, 폴더 없이 빌리면 앞 제한을 물려받지 않고 전체가 돌아온다.
#[test]
fn alloc_folders_restrict_and_plain_alloc_restores() {
    let rig = Rig::new();
    rig.folder_bare(&rig.folder_origin(false));
    let slot = rig.create_folders(None, None);
    let dir = rig.slot_dir(&slot);
    assert!(dir.join("b/y").is_file());
    let leased = rig.alloc_folders("t", Some(&["a"])).unwrap();
    assert_eq!((leased.slot.as_str(), leased.state.as_str(), leased.session.as_str()), (slot.as_str(), "leased", "t"));
    assert!(!dir.join("b/y").exists());
    assert_eq!(rig.tag(&dir, "b/y"), Some('S'));
    assert_eq!(rig.git(&dir, &["status", "--porcelain"]), "");

    let limited = rig.create_folders(Some(&["a"]), None);
    let limited_dir = rig.slot_dir(&limited);
    assert!(!limited_dir.join("b/y").exists());
    assert_eq!(rig.alloc_folders("t2", None).unwrap().slot, limited);
    assert!(limited_dir.join("b/y").is_file() && limited_dir.join("c/deep/f").is_file());
    assert_eq!(rig.git(&limited_dir, &["config", "--type=bool", "--get", "core.sparseCheckout"]), "false");
    assert_eq!(rig.git(&limited_dir, &["status", "--porcelain"]), "");
}

/// Python `test_alloc_refuses_to_change_folders_of_a_dirty_slot`: 커밋 안 한 변경이 있는 idle 슬롯의 폴더는 바꾸지 않는다.
#[test]
fn alloc_refuses_to_change_folders_of_a_dirty_slot() {
    let rig = Rig::new();
    rig.folder_bare(&rig.folder_origin(false));
    let slot = rig.create_folders(None, None);
    let dir = rig.slot_dir(&slot);
    std::fs::write(dir.join("b/y"), "edited\n").unwrap();
    assert!(folders_refusal(rig.alloc_folders("t", Some(&["a"])).unwrap_err()).contains("커밋 안 한 변경"));
    assert_eq!(rig.lease_row(&slot).state, "idle");
    assert_eq!(std::fs::read_to_string(dir.join("b/y")).unwrap(), "edited\n");
    assert_eq!(rig.git_code(&dir, &["config", "--get", "core.sparseCheckout"]), 1);
}

/// Python `test_dirty_sparse_slot_refuses_disable_and_preserves_release_folders`: 반납해도 폴더 제한은 남고, dirty 면 제한을 풀지 않는다.
#[test]
fn dirty_sparse_slot_refuses_disable_and_keeps_released_folders() {
    let rig = Rig::new();
    rig.folder_bare(&rig.folder_origin(false));
    let slot = rig.create_folders(Some(&["a"]), Some("t"));
    rig.run(|ctx| release(ctx, &slot, Some("t"))).unwrap();
    let folders = || rig.run(|ctx| pm_infra::sparse_checkout::slot_folders(ctx, &slot)).unwrap();
    assert_eq!(folders(), Some(vec!["a".to_string()]));
    std::fs::write(rig.slot_dir(&slot).join("a/x"), "edited\n").unwrap();
    assert!(folders_refusal(rig.alloc_folders("t", None).unwrap_err()).contains("커밋 안 한 변경"));
    assert_eq!(folders(), Some(vec!["a".to_string()]));
    assert_eq!(rig.lease_row(&slot).state, "idle");
    assert_eq!(std::fs::read_to_string(rig.slot_dir(&slot).join("a/x")).unwrap(), "edited\n");
}

/// Python `test_folder_limit_stays_in_its_slot`: 폴더 규칙은 그 슬롯에만 걸린다. 공용 저장소는 bare 그대로, 옆 슬롯은 전체·깨끗하고
/// 제한을 풀어도 옆 슬롯은 바뀌지 않는다.
#[test]
fn folder_limit_stays_in_its_slot() {
    let rig = Rig::new();
    let bare = rig.folder_bare(&rig.folder_origin(false));
    let limited = rig.create_folders(Some(&["a"]), None);
    let full = rig.create_folders(None, None);
    let full_dir = rig.slot_dir(&full);
    assert!(worktree_config_files(&bare).contains(&bare.join("config.worktree")), "처음 제한에서 git 이 core.bare 를 옮긴다");
    let full_slot_untouched = || {
        assert_eq!(rig.git(&bare, &["rev-parse", "--is-bare-repository"]), "true");
        assert_eq!(rig.git(&full_dir, &["rev-parse", "--is-bare-repository"]), "false");
        for (relative, _) in ORIGIN_FILES {
            assert!(full_dir.join(relative).is_file(), "{relative}");
        }
        assert_eq!(rig.git(&full_dir, &["status", "--porcelain"]), "");
        assert_eq!(rig.git_code(&full_dir, &["config", "--get", "core.sparseCheckout"]), 1);
    };
    full_slot_untouched();
    assert_eq!(rig.alloc_folders("t", None).unwrap().slot, limited);
    assert!(rig.slot_dir(&limited).join("b/y").is_file());
    full_slot_untouched();
}

/// Python `test_invalid_folders_are_refused_before_any_side_effect`: 잘못된 폴더는 만들기·대여 모두 부작용 없이 거절한다.
#[test]
fn invalid_folders_are_refused_before_any_side_effect() {
    let rig = Rig::new();
    let origin = rig.folder_origin(false);
    let head = rig.git(&origin, &["rev-parse", "HEAD"]);
    rig.git(&origin, &["update-index", "--add", "--cacheinfo", &format!("160000,{head},sub")]);
    rig.git(&origin, &["commit", "-q", "-m", "gitlink only"]);
    let bare = rig.folder_bare(&origin);
    let baseline = std::fs::read(bare.join("config")).unwrap();
    let bad_sets: Vec<Vec<String>> = INVALID_FOLDERS.iter().map(|value| vec![value.to_string()]).chain([Vec::new()]).collect();
    for bad in &bad_sets {
        let request = CreateSlot { repo: "A", base: "main", owner_task: None, readonly: false, folders: Some(bad) };
        let error = rig.run(|ctx| create_slot(ctx, &request)).unwrap_err();
        folders_refusal(error);
        assert!(!rig.slot_dir("work/A_1").exists(), "{bad:?}");
        assert_eq!(rig.leases_bytes(), None, "{bad:?}");
        assert_shared_config_untouched(&rig, &bare, &baseline);
    }
    // Rust 슬롯 만들기는 submodule 을 늘 받으므로(설계: `init_submodules` 인자 없음) URL 없는 gitlink 를 뺀 커밋에서 전체 슬롯을 만들고,
    // 그 슬롯에서 gitlink 를 다시 커밋해 대여의 `sub` 거절을 본다.
    rig.git(&origin, &["rm", "-q", "--cached", "sub"]);
    rig.git(&origin, &["commit", "-q", "-m", "drop gitlink"]);
    let slot = rig.create_folders(None, None);
    let dir = rig.slot_dir(&slot);
    rig.git(&dir, &["update-index", "--add", "--cacheinfo", &format!("160000,{head},sub")]);
    rig.git(&dir, &["commit", "-q", "-m", "gitlink only"]);
    let baseline = std::fs::read(bare.join("config")).unwrap();
    for bad in &bad_sets {
        folders_refusal(rig.run(|ctx| alloc(ctx, "A", "t", Some(bad))).unwrap_err());
        let row = rig.lease_row(&slot);
        assert_eq!((row.state.as_str(), row.session.as_str()), ("idle", ""), "{bad:?}");
        assert!(dir.join("b/y").is_file(), "{bad:?}");
        assert_shared_config_untouched(&rig, &bare, &baseline);
    }
}

/// Python `test_slot_git_status_reports_the_folders_git_holds`: 현황의 폴더는 git 이 정규화한 목록(`a a/sub b` → `a b`), 전체 슬롯은
/// 없음, 한글은 원문, cone 이 아닌 제한은 거절.
#[test]
fn slot_git_status_reports_the_folders_git_holds() {
    let rig = Rig::new();
    rig.folder_bare(&rig.folder_origin(false));
    let limited = rig.create_folders(Some(&["a", "a/sub", "b"]), None);
    let full = rig.create_folders(None, None);
    let korean = rig.create_folders(Some(&["한글"]), None);
    let folders = |slot: &str| rig.run(|ctx| slot_git_status(ctx, slot, &mut RepoReads::default())).map(|row| dumps(row.get("folders").unwrap(), JsonLayout::OneLine));
    assert_eq!(folders(&limited).unwrap(), r#"["a", "b"]"#);
    assert_eq!(folders(&full).unwrap(), "null");
    assert_eq!(folders(&korean).unwrap(), r#"["한글"]"#);
    rig.git(&rig.slot_dir(&limited), &["sparse-checkout", "set", "--no-cone", "/a/*"]);
    assert!(folders_refusal(folders(&limited).unwrap_err()).contains("cone"));
}

/// Python `test_slots_without_folders_never_touch_the_shared_config`: 폴더 없는 만들기·대여·반납·다시 대여는 공용 config 를 바꾸지 않는다.
#[test]
fn slots_without_folders_never_touch_the_shared_config() {
    let rig = Rig::new();
    let bare = rig.folder_bare(&rig.folder_origin(false));
    let slot = rig.create_folders(None, None);
    let baseline = std::fs::read(bare.join("config")).unwrap();
    assert_shared_config_untouched(&rig, &bare, &baseline);
    let leased = rig.alloc_folders("t", None).unwrap();
    assert_eq!((leased.slot.as_str(), leased.state.as_str()), (slot.as_str(), "leased"));
    assert_shared_config_untouched(&rig, &bare, &baseline);
    rig.run(|ctx| release(ctx, &slot, Some("t"))).unwrap();
    assert_shared_config_untouched(&rig, &bare, &baseline);
    rig.alloc_folders("t2", None).unwrap();
    assert_shared_config_untouched(&rig, &bare, &baseline);
}

/// Python `test_alloc_folder_validation_precedes_branch_checkout` 의 이 티켓 몫(`branch`·`resume` 갈래는 설계 P13 으로 옮기지 않음):
/// 없는 폴더·dirty·옛 git 은 슬롯·설정·기록을 그대로 두고 checkout·sparse-checkout 을 부르지 않는다. 성공이면 판 확인·폴더 확인·dirty
/// 확인이 폴더 규칙보다 먼저이고 한 번씩이다.
#[test]
fn alloc_folder_validation_precedes_any_change() {
    let rig = Rig::new();
    let bare = rig.folder_bare(&rig.folder_origin(false));
    let slot = rig.create_folders(None, None);
    let dir = rig.slot_dir(&slot);
    let snapshot = || {
        let mut configs = vec![std::fs::read(bare.join("config")).unwrap()];
        configs.extend(worktree_config_files(&bare).iter().map(|path| std::fs::read(path).unwrap()));
        (rig.git(&dir, &["rev-parse", "HEAD"]), std::fs::read(dir.join("b/y")).unwrap(), configs, rig.leases_bytes())
    };
    for failure in ["bad-folder", "dirty", "old-git"] {
        if failure == "dirty" {
            std::fs::write(dir.join("b/y"), "uncommitted\n").unwrap();
        }
        let before = snapshot();
        let spy = Spy { version: (failure == "old-git").then_some("2.35.8"), ..rig.spy() };
        let folders = [if failure == "bad-folder" { "nope" } else { "a" }.to_string()];
        let error = rig.run_with(&spy, &Shared::default(), |ctx| alloc(ctx, "A", "t", Some(&folders))).unwrap_err();
        folders_refusal(error);
        assert_eq!(snapshot(), before, "{failure}");
        assert!(!spy.calls.borrow().iter().any(|call| call[0] == "checkout" || call[0] == "sparse-checkout"), "{failure}");
        if failure == "dirty" {
            std::fs::write(dir.join("b/y"), "y\n").unwrap();
        }
    }
    let spy = rig.spy();
    let leased = rig.run_with(&spy, &Shared::default(), |ctx| alloc(ctx, "A", "t", Some(&["a".to_string()]))).unwrap();
    assert_eq!(leased.state, "leased");
    assert!(dir.join("a/x").is_file() && !dir.join("b/y").exists());
    let calls = spy.calls.borrow();
    let first = |prefix: &[&str]| calls.iter().position(|call| call.len() >= prefix.len() && call[..prefix.len()] == *prefix).unwrap();
    let rule = first(&["sparse-checkout"]);
    assert!(first(&["version"]) < rule && first(&["ls-tree", "-z", "--", "HEAD", "a"]) < rule && first(&["status"]) < rule, "{calls:?}");
    assert_eq!(calls.iter().filter(|call| *call == &["version"]).count(), 1);
    assert_eq!(calls.iter().filter(|call| *call == &["ls-tree", "-z", "--", "HEAD", "a"]).count(), 1);
}

// ── 폴더 지정과 submodule ──

/// Python `test_submodules_outside_the_folders_are_neither_initialized_nor_reported`: 폴더 밖 submodule(`c/subm`)은 받지 않고 현황·sync
/// 가 세지 않는다.
#[test]
fn submodules_outside_the_folders_are_neither_initialized_nor_reported() {
    let rig = Rig::new();
    rig.folder_bare(&rig.folder_origin(true));
    let slot = rig.create_folders(Some(&["a"]), None);
    let dir = rig.slot_dir(&slot);
    assert!(dir.join("a/subm/lib.txt").is_file() && dir.join("rootsub/lib.txt").is_file());
    assert!(!dir.join("c/subm").exists());
    let rows = rig.submodule_rows(&slot);
    assert_eq!(rows.iter().map(|row| row.0.as_str()).collect::<Vec<_>>(), ["a/subm", "rootsub"]);
    assert!(!rows.iter().any(|row| row.2));
    let stderr = Shared::default();
    rig.run_with(&RealGit::new(&rig.env).unwrap(), &stderr, |ctx| sync(ctx, &slot)).unwrap();
    assert!(!String::from_utf8_lossy(&stderr.0.borrow()).contains("c/subm"));
    assert!(!dir.join("c/subm").exists());
}

/// Python `test_alloc_initializes_submodules_in_the_folders_it_checks_out`: 대여가 꺼낸 폴더의 submodule 을 받고, 브랜치 위
/// submodule(dev 작업)은 그대로 둔다.
#[test]
fn alloc_initializes_submodules_in_the_folders_it_checks_out() {
    let rig = Rig::new();
    rig.folder_bare(&rig.folder_origin(true));
    let slots: Vec<String> = (0..3).map(|_| rig.create_folders(Some(&["a"]), None)).collect();
    for slot in &slots {
        rig.git(&rig.slot_dir(slot).join("a/subm"), &["checkout", "-q", "-b", "dev-a"]);
    }
    let cases: [Option<&[&str]>; 3] = [None, Some(&["c"]), Some(&["a", "b"])];
    for (slot, folders) in slots.iter().zip(cases) {
        assert_eq!(&rig.alloc_folders("t", folders).unwrap().slot, slot);
        let dir = rig.slot_dir(slot);
        assert_eq!(rig.git(&dir.join("a/subm"), &["symbolic-ref", "--short", "HEAD"]), "dev-a");
        let rows = rig.submodule_rows(slot);
        let c_row = rows.iter().find(|row| row.0 == "c/subm");
        if folders == Some(&["a", "b"]) {
            assert!(!dir.join("c/subm").exists());
            assert_eq!(rig.tag(&dir, "c/subm"), Some('S'));
            assert!(c_row.is_none());
        } else {
            assert!(dir.join("c/subm/lib.txt").is_file(), "{folders:?}");
            assert_eq!(c_row.unwrap().1, "pinned");
        }
        assert!(!rows.iter().any(|row| row.2), "{rows:?}");
    }
}

/// Python `test_deinitialized_empty_directory_is_initialized_by_sync`: deinit 한 submodule 은 uninitialized, dev 는 1(브랜치 그대로),
/// sync 가 받는다.
#[test]
fn deinitialized_empty_directory_is_initialized_by_sync() {
    let rig = Rig::new();
    rig.folder_bare(&rig.folder_origin(true));
    let slot = rig.create_folders(None, None);
    let dir = rig.slot_dir(&slot);
    rig.git(&dir, &["checkout", "-q", "-b", "A_1"]);
    rig.git(&dir, &["submodule", "deinit", "-q", "-f", "c/subm"]);
    let before = rig.git(&dir, &["symbolic-ref", "HEAD"]);
    assert_eq!(rig.submodule_row(&slot, "c/subm").unwrap().0, "uninitialized");
    assert_eq!(rig.run(|ctx| dev(ctx, &slot, "c/subm", "dev")).unwrap().0, 1);
    assert_eq!(rig.git(&dir, &["symbolic-ref", "HEAD"]), before);
    rig.run(|ctx| sync(ctx, &slot)).unwrap();
    assert!(dir.join("c/subm/lib.txt").is_file());
}

/// Python `test_empty_submodule_directory_is_uninitialized_not_dev`: 브랜치 전환으로 생긴 빈 submodule 폴더는 uninitialized(경고),
/// dev 는 1, sync 뒤 pinned.
#[test]
fn empty_submodule_directory_is_uninitialized_not_dev() {
    let rig = Rig::new();
    let origin = rig.folder_origin(true);
    let bare = rig.folder_bare(&origin);
    let first = rig.create_folders(None, None);
    let second = rig.create_folders(None, None);
    rig.git(&origin, &["checkout", "-q", "-b", "feat-newsub"]);
    rig.git(&origin, &["submodule", "add", "-q", &display(&rig.root.join("sub-origin")), "a/newsub"]);
    rig.git(&origin, &["commit", "-q", "-m", "new submodule"]);
    rig.git(&bare, &["fetch", "-q", "origin"]);
    rig.git(&bare, &["update-ref", "refs/heads/feat-newsub", "refs/remotes/origin/feat-newsub"]);
    rig.run(|ctx| switch(ctx, &first, "feat-newsub")).unwrap();
    assert!(rig.slot_dir(&first).join("a/newsub/lib.txt").is_file());
    let dir = rig.slot_dir(&second);
    rig.git(&dir, &["checkout", "-q", "--no-recurse-submodules", "-b", "with-empty", "origin/feat-newsub"]);
    assert!(dir.join("a/newsub").is_dir());
    assert_eq!(rig.git(&dir.join("a/newsub"), &["rev-parse", "--show-prefix"]), "a/newsub/");
    let before = rig.git(&dir, &["symbolic-ref", "HEAD"]);
    assert_eq!(rig.submodule_row(&second, "a/newsub"), Some(("uninitialized".to_string(), true, false)));
    assert_eq!(rig.run(|ctx| dev(ctx, &second, "a/newsub", "feat-x")).unwrap().0, 1);
    assert_eq!(rig.git(&dir, &["symbolic-ref", "HEAD"]), before);
    rig.run(|ctx| sync(ctx, &second)).unwrap();
    assert!(dir.join("a/newsub/lib.txt").is_file());
    assert_eq!(rig.submodule_row(&second, "a/newsub").unwrap().0, "pinned");
}

/// Python `test_hand_widening_is_judged_like_any_empty_submodule`: 손으로 폴더를 넓혀 생긴 빈 submodule 도 같은 판정이다.
#[test]
fn hand_widening_is_judged_like_any_empty_submodule() {
    let rig = Rig::new();
    rig.folder_bare(&rig.folder_origin(true));
    let slot = rig.create_folders(Some(&["a"]), None);
    let dir = rig.slot_dir(&slot);
    rig.git(&dir, &["checkout", "-q", "-b", "A_1"]);
    let before = rig.git(&dir, &["symbolic-ref", "HEAD"]);
    assert_eq!(rig.run(|ctx| dev(ctx, &slot, "c/subm", "feat-x")).unwrap().0, 1);
    rig.git(&dir, &["sparse-checkout", "add", "c"]);
    assert_eq!(rig.submodule_row(&slot, "c/subm").map(|row| (row.0, row.1)), Some(("uninitialized".to_string(), true)));
    assert_eq!(rig.run(|ctx| dev(ctx, &slot, "c/subm", "feat-x")).unwrap().0, 1);
    assert_eq!(rig.git(&dir, &["symbolic-ref", "HEAD"]), before);
    rig.run(|ctx| sync(ctx, &slot)).unwrap();
    assert!(dir.join("c/subm/lib.txt").is_file());
    assert_eq!(rig.submodule_row(&slot, "c/subm").unwrap().0, "pinned");
}

/// Python `test_populated_inactive_detached_submodule_is_preserved`(dirty 거짓·참 두 펼침): 옆 슬롯의 deinit 으로 비활성이 된 채워진
/// 분리 HEAD submodule 은 drift(경고)로 보이고 sync 가 건드리지 않으며, 폴더를 바꾸는 대여는 커밋 안 한 변경으로 거절한다.
#[test]
fn populated_inactive_detached_submodule_is_preserved() {
    for dirty in [false, true] {
        let rig = Rig::new();
        let bare = rig.folder_bare(&rig.folder_origin(true));
        let first = rig.create_folders(None, None);
        let second = rig.create_folders(None, None);
        rig.alloc_folders("t", None).unwrap();
        let sub = rig.slot_dir(&second).join("c/subm");
        std::fs::write(sub.join("lib.txt"), "other pin\n").unwrap();
        rig.git(&sub, &["commit", "-q", "-am", "local detached commit"]);
        let before = rig.git(&sub, &["rev-parse", "HEAD"]);
        if dirty {
            std::fs::write(sub.join("lib.txt"), "uncommitted\n").unwrap();
        }
        rig.git(&rig.slot_dir(&first), &["submodule", "deinit", "-q", "-f", "c/subm"]);
        assert_eq!(rig.submodule_row(&second, "c/subm"), Some(("drift".to_string(), true, dirty)));
        rig.run(|ctx| sync(ctx, &second)).unwrap();
        assert_eq!(rig.git(&sub, &["rev-parse", "HEAD"]), before);
        assert_eq!(std::fs::read_to_string(sub.join("lib.txt")).unwrap(), if dirty { "uncommitted\n" } else { "other pin\n" });
        assert!(folders_refusal(rig.alloc_folders("t", Some(&["a", "c"])).unwrap_err()).contains("커밋 안 한 변경"));
        assert_eq!(rig.git(&sub, &["rev-parse", "HEAD"]), before);
        assert_eq!(rig.git_code(&bare, &["config", "--get", "submodule.c/subm.url"]), 1);
    }
}

/// Python `test_populated_inactive_submodule_keeps_its_dev_work`: 비활성이 된 채워진 dev submodule 은 dev-ahead(dirty)로 보이고 sync·
/// 대여가 브랜치와 작업을 그대로 둔다.
#[test]
fn populated_inactive_submodule_keeps_its_dev_work() {
    let rig = Rig::new();
    let bare = rig.folder_bare(&rig.folder_origin(true));
    let first = rig.create_folders(None, None);
    let second = rig.create_folders(None, None);
    rig.alloc_folders("t", None).unwrap();
    let dir = rig.slot_dir(&second);
    let sub = dir.join("c/subm");
    rig.git(&sub, &["checkout", "-q", "-b", "dev-c"]);
    std::fs::write(sub.join("lib.txt"), "dev-uncommitted\n").unwrap();
    rig.git(&rig.slot_dir(&first), &["submodule", "deinit", "-q", "-f", "c/subm"]);
    assert!(rig.git(&dir, &["submodule", "status"]).lines().any(|line| line.starts_with('-') && line.contains("c/subm")));
    assert_eq!(rig.git(&sub, &["rev-parse", "--show-prefix"]), "");
    assert_eq!(rig.submodule_row(&second, "c/subm").map(|row| (row.0, row.2)), Some(("dev-ahead".to_string(), true)));
    rig.run(|ctx| sync(ctx, &second)).unwrap();
    assert_eq!(rig.git(&sub, &["symbolic-ref", "--short", "HEAD"]), "dev-c");
    assert_eq!(std::fs::read_to_string(sub.join("lib.txt")).unwrap(), "dev-uncommitted\n");
    std::fs::write(sub.join("lib.txt"), "lib\n").unwrap();
    rig.alloc_folders("t", Some(&["a", "c"])).unwrap();
    assert_eq!(rig.git(&sub, &["symbolic-ref", "--short", "HEAD"]), "dev-c");
    assert_eq!(rig.git_code(&bare, &["config", "--get", "submodule.c/subm.url"]), 1);
}
