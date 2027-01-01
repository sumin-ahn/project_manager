//! 실제 git 으로 올리기, 받기, 끊김의 장면을 돌린다. 끊김은 정해진 자리에서 멈추고, 경합은 그 자리에 다른 PC 의 쓰기를 끼운다.
//!
//! 배치: `r.git`(board 의 원격), `a`, `b`(저마다 board 를 따로 뗀 PM 홈). PM 홈까지 쓰는 장면은 `h.git`(PM 홈의 원격)이 더 있다.

use super::*;
use crate::board_git::testhome::{hermetic_env, sh, PlainDir};
use crate::clock::SystemClock;
use crate::env::Env;
use crate::git::scripted::{timed_out, Intercept};
use crate::git::{CachingGit, RealGit};
use crate::out::Out;
use pm_core::home::Home;
use std::rc::Rc;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};

// ── 자리마다 끼어들기 ───────────────────────────────────────────────────────

type Hook = Box<dyn FnOnce()>;

thread_local! {
    static HOOKS: RefCell<BTreeMap<(PathBuf, String), Hook>> = RefCell::default();
}

/// 제품 코드의 자리. 정해 둔 일이 있으면 한 번 한다.
pub(crate) fn at(root: &Path, point: &str) {
    let hook = HOOKS.with(|hooks| hooks.borrow_mut().remove(&(root.to_path_buf(), point.to_string())));
    if let Some(hook) = hook {
        hook();
    }
}

fn on(root: &Path, point: &str, hook: impl FnOnce() + 'static) {
    HOOKS.with(|hooks| hooks.borrow_mut().insert((root.to_path_buf(), point.to_string()), Box::new(hook)));
}

/// 그 자리에서 프로세스가 끝난 것과 같다. 오류 처리도 임시 폴더 치우기도 돌지 않는다.
struct Crash;

fn crash_at(root: &Path, point: &str) {
    on(root, point, || resume_unwind(Box::new(Crash)));
}

const BRING_POINTS: [&str; 5] = ["bring:before-files", "bring:after-one-file", "bring:after-files", "bring:after-index", "bring:after-head"];

fn points(remote: bool) -> Vec<&'static str> {
    let before = if remote { vec!["pending", "before-push", "after-push"] } else { vec!["pending"] };
    before.into_iter().chain(BRING_POINTS).collect()
}

// ── PC 하나 ─────────────────────────────────────────────────────────────────

#[derive(Clone)]
struct Pc {
    env: Rc<Env>,
    home: Home,
}

type Plan<'p> = &'p mut dyn FnMut(&mut Edits) -> Result<Planned<()>, PmError>;
/// (끝, 표준 오류). 끝은 커밋했으면 그 번호.
type Ran = (Result<Option<String>, String>, String);

fn told(error: PmError) -> String {
    match error {
        PmError::Reject(text) => text,
        PmError::Engine(error) => error.lines().join("\n"),
    }
}

impl Pc {
    fn board(&self) -> &Path {
        &self.home.board_root
    }

    fn root(&self) -> &Path {
        &self.home.root
    }

    fn ctx<T>(&self, git: &dyn GitRunner, body: impl FnOnce(&Ctx) -> Result<T, PmError>) -> (Result<T, String>, String) {
        let (out, captured) = Out::capture();
        let result = body(&Ctx { home: self.home.clone(), cwd: &self.home.root, env: &self.env, git, out: &out, clock: &SystemClock });
        let errors = captured.lines().into_iter().filter(|(error, _)| *error).map(|(_, line)| line).collect::<Vec<_>>().join("\n");
        (result.map_err(told), errors)
    }

    fn real<T>(&self, body: impl FnOnce(&Ctx) -> Result<T, PmError>) -> (Result<T, String>, String) {
        let real = RealGit::new(&self.env).unwrap();
        self.ctx(&CachingGit::new(&real), body)
    }

    fn push_with(&self, git: &dyn GitRunner, plan: Plan) -> Ran {
        self.ctx(git, |ctx| Ok(push_record(ctx, Place::Board, plan)?.expect("멈추지 않는 plan").commit))
    }

    fn push(&self, plan: Plan) -> Ran {
        self.push_to(Place::Board, plan)
    }

    fn push_to(&self, place: Place, plan: Plan) -> Ran {
        self.real(|ctx| Ok(push_record(ctx, place, plan)?.expect("멈추지 않는 plan").commit))
    }

    fn done(&self, plan: Plan) -> String {
        let (result, errors) = self.push(plan);
        result.unwrap_or_else(|why| panic!("{why}\n{errors}"));
        errors
    }

    fn refused(&self, plan: Plan) -> String {
        self.push(plan).0.expect_err("멈춰야 한다")
    }

    fn crashed(&self, point: &str, plan: Plan) {
        assert!(self.may_crash(point, plan), "{point} 에서 끊겨야 한다");
    }

    /// 그 자리를 지나지 않는 쓰기면(바꿀 파일이 없음) 끝까지 돌고 거짓이다.
    fn may_crash(&self, point: &str, plan: Plan) -> bool {
        crash_at(self.board(), point);
        let crashed = catch_unwind(AssertUnwindSafe(|| self.push(plan))).is_err();
        HOOKS.with(|hooks| hooks.borrow_mut().clear());
        crashed
    }

    fn receive(&self) -> Result<(), String> {
        self.real(|ctx| receive(ctx, Place::Board)).0
    }

    fn git(&self, args: &[&str]) -> String {
        sh(&self.env, self.board(), args)
    }

    fn head(&self) -> String {
        self.git(&["rev-parse", "HEAD"])
    }

    fn status(&self) -> Vec<String> {
        lines(&self.git(&["status", "--porcelain", "-uall"]))
    }

    fn subjects(&self) -> Vec<String> {
        lines(&self.git(&["log", "--format=%s"]))
    }

    fn text(&self, rel: &str) -> Option<String> {
        text_at(&self.board().join(rel))
    }

    fn put(&self, rel: &str, text: &str) {
        put(&self.board().join(rel), text);
    }

    fn edit(&self, rel: &str, from: &str, to: &str) {
        let text = self.text(rel).unwrap();
        assert!(text.contains(from), "{rel}: {text}");
        self.put(rel, &text.replace(from, to));
    }

    fn hand_commit(&self) {
        hand_commit(&self.env, self.board());
    }

    fn marker(&self) -> Option<Marker> {
        pending(&record_marker_file(&self.home, true)).map_err(told).unwrap()
    }

    fn home_marker(&self) -> Option<Marker> {
        pending(&record_marker_file(&self.home, false)).map_err(told).unwrap()
    }

    /// 견줄 상태 — 파일, 브랜치, ref. git 2.48 부터 fetch 가 스스로 만드는 `origin/HEAD` 는 뺀다.
    fn state(&self) -> (Vec<String>, String, Vec<String>) {
        let refs = lines(&self.git(&["for-each-ref"])).into_iter().filter(|line| !line.ends_with("refs/remotes/origin/HEAD")).collect();
        (self.status(), self.git(&["rev-parse", "-q", "HEAD"]), refs)
    }
}

fn lines(text: &str) -> Vec<String> {
    text.lines().map(str::to_string).collect()
}

fn text_at(path: &Path) -> Option<String> {
    path.exists().then(|| String::from_utf8(std::fs::read(path).unwrap()).unwrap())
}

fn put(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn hand_commit(env: &Env, root: &Path) {
    put(&root.join("notes.md"), "hand\n");
    sh(env, root, &["add", "notes.md"]);
    sh(env, root, &["commit", "-q", "-m", "hand", "--", "notes.md"]);
}

fn hook(path: &Path, body: &str) {
    put(path, &format!("#!/bin/sh\n{body}\n"));
    #[cfg(unix)]
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
}

/// 이 폴더의 파일을 바꾸지 못하게 한다. 놓으면 풀린다.
struct Blocked {
    #[cfg(unix)]
    folder: PathBuf,
    #[cfg(windows)]
    _held: std::fs::File,
}

impl Blocked {
    fn new(file: &Path) -> Blocked {
        #[cfg(unix)]
        {
            let folder = file.parent().unwrap().to_path_buf();
            std::fs::set_permissions(&folder, std::os::unix::fs::PermissionsExt::from_mode(0o555)).unwrap();
            Blocked { folder }
        }
        #[cfg(windows)]
        {
            // 공유 지우기 없이 연 다른 프로그램.
            let mut options = std::fs::OpenOptions::new();
            std::os::windows::fs::OpenOptionsExt::share_mode(options.read(true), 1);
            Blocked { _held: options.open(file).unwrap() }
        }
    }
}

#[cfg(unix)]
impl Drop for Blocked {
    fn drop(&mut self) {
        // 시험이 이미 실패해 폴더가 지워졌을 수 있다.
        let _gone = std::fs::set_permissions(&self.folder, std::os::unix::fs::PermissionsExt::from_mode(0o755));
    }
}

// ── 배치 ────────────────────────────────────────────────────────────────────

const ROUND: &str = "tickets/rounds/T-0001/01-developer.md";
const OPEN1: &str = "tickets/open/T-0001-a.md";
const CLAIMED1: &str = "tickets/claimed/T-0001-a.md";
const DRAFT2: &str = "tickets/draft/T-0002-d.md";
const OPEN2: &str = "tickets/open/T-0002-d.md";
const LOG: &str = "log/current.md";
const FILLED: &str = "---\nid: T-0002\nstatus: draft\n---\n# two\n\nthe goal\n\nthe done\n";
const ROUND_EDITING: &str = " M tickets/rounds/T-0001/01-developer.md";

struct World {
    dir: PlainDir,
    env: Rc<Env>,
    a: Pc,
    b: Pc,
}

fn pc_at(dir: &Path, env: &Rc<Env>, name: &str) -> Pc {
    let root = dir.join(name);
    let home = crate::paths::home_at(&root, None, Some(&root.join(".project_manager/board"))).unwrap();
    Pc { env: env.clone(), home }
}

fn clone(env: &Env, from: &Path, to: &Path) {
    std::fs::create_dir_all(to.parent().unwrap()).unwrap();
    sh(env, to.parent().unwrap(), &["clone", "-q", &display(from), &display(to)]);
}

fn bare(env: &Env, at: &Path) {
    sh(env, at.parent().unwrap(), &["init", "-q", "--bare", &display(at)]);
    sh(env, at, &["symbolic-ref", "HEAD", "refs/heads/main"]);
}

fn init(env: &Env, root: &Path) {
    std::fs::create_dir_all(root).unwrap();
    sh(env, root, &["init", "-q"]);
    sh(env, root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
}

impl World {
    fn new() -> World {
        World::with(true, &[])
    }

    fn local() -> World {
        World::with(false, &[])
    }

    fn with(remote: bool, config: &[(&str, &str)]) -> World {
        let dir = PlainDir::new();
        let env = Rc::new(hermetic_env(dir.path()));
        let (a, b) = (pc_at(dir.path(), &env, "a"), pc_at(dir.path(), &env, "b"));
        let seed = |pc: &Pc| {
            for (key, value) in config {
                pc.git(&["config", key, value]);
            }
        };
        init(&env, a.board());
        seed(&a);
        a.put(OPEN1, "---\nid: T-0001\nstatus: open\nclaimed_by: null\n---\n# one\n\nbody 1\n\nbody 2\n");
        a.put(DRAFT2, "---\nid: T-0002\nstatus: draft\n---\n# two\n\n<goal>\n\n<done>\n");
        a.put(ROUND, "round\n\nempty\n");
        a.put(LOG, "# log\n\n## first\n- x\n");
        a.put(".gitattributes", "log/current.md merge=union\n*.md text eol=lf\n");
        a.git(&["add", "-A"]);
        a.git(&["commit", "-q", "-m", "init"]);
        let world = World { dir, env, a, b };
        if remote {
            bare(&world.env, &world.remote());
            world.a.git(&["remote", "add", "origin", &display(&world.remote())]);
            world.a.git(&["push", "-q", "-u", "origin", "main"]);
            clone(&world.env, &world.remote(), world.b.board());
            seed(&world.b);
        }
        world
    }

    fn remote(&self) -> PathBuf {
        self.dir.path().join("r.git")
    }

    fn at_remote(&self, args: &[&str]) -> String {
        sh(&self.env, &self.remote(), args)
    }

    fn remote_head(&self) -> String {
        self.at_remote(&["rev-parse", "main"])
    }

    fn remote_files(&self) -> String {
        self.at_remote(&["ls-tree", "-r", "--name-only", "main"])
    }

    fn remote_subjects(&self) -> Vec<String> {
        lines(&self.at_remote(&["log", "--format=%s", "main"]))
    }

    /// a 가 올리기 직전에 b 가 먼저 올린다.
    fn b_first(&self, point: &str, plan: impl Fn() -> Box<PlanFn> + 'static) {
        let b = self.b.clone();
        on(self.a.board(), point, move || {
            b.done(&mut *plan());
        });
    }
}

type PlanFn = dyn FnMut(&mut Edits) -> Result<Planned<()>, PmError>;

fn go(message: &str) -> Result<Planned<()>, PmError> {
    Ok(Planned::Go { message: message.to_string(), done: () })
}

fn read(edits: &mut Edits, rel: &str) -> Result<Option<String>, PmError> {
    let path = edits.root.join(rel);
    Ok(edits.read(&path)?.map(|bytes| String::from_utf8(bytes).unwrap()))
}

fn write(edits: &mut Edits, rel: &str, text: &str) {
    let path = edits.root.join(rel);
    edits.write(&path, text.as_bytes().to_vec()).map_err(told).unwrap();
}

fn remove(edits: &mut Edits, rel: &str) {
    let path = edits.root.join(rel);
    edits.remove(&path).map_err(told).unwrap();
}

/// 이 PC 의 파일로 다음 번호를 정해 새 티켓을 쓴다.
fn new(title: &str) -> Box<PlanFn> {
    let title = title.to_string();
    Box::new(move |edits| {
        let mut top = 0;
        for status in ["open", "draft", "claimed", "done"] {
            for name in crate::fs::listed_names(&edits.root.join("tickets").join(status)).unwrap() {
                top = top.max(name.get(2..6).and_then(|digits| digits.parse().ok()).unwrap_or(0));
            }
        }
        write(edits, &format!("tickets/open/T-{:04}-{title}.md", top + 1), &format!("---\nstatus: open\n---\n# {title}\n"));
        go(&format!("new {title}"))
    })
}

fn moving(message: &'static str, from: &'static str, to: &'static str, swaps: Vec<(String, String)>) -> Box<PlanFn> {
    Box::new(move |edits| {
        let Some(text) = read(edits, from)? else { return Err(stopped(format!("{from} 이 없다"))) };
        remove(edits, from);
        write(edits, to, &swaps.iter().fold(text, |text, (old, new)| text.replace(old, new)));
        go(message)
    })
}

fn claim(who: &str) -> Box<PlanFn> {
    let swaps = [("status: open", "status: claimed".to_string()), ("claimed_by: null", format!("claimed_by: {who}"))];
    moving("claim", OPEN1, CLAIMED1, swaps.into_iter().map(|(old, new)| (old.to_string(), new)).collect())
}

fn promote() -> Box<PlanFn> {
    moving("promote", DRAFT2, OPEN2, vec![("status: draft".into(), "status: open".into())])
}

fn including(message: &'static str, rels: &[&str]) -> Box<PlanFn> {
    let rels: Vec<String> = rels.iter().map(|rel| rel.to_string()).collect();
    Box::new(move |edits| {
        edits.mark_conflicts();
        for rel in &rels {
            let path = edits.root.join(rel);
            edits.include(&path)?;
        }
        go(message)
    })
}

fn swapping(message: &'static str, rel: &'static str, from: &'static str, to: &'static str) -> Box<PlanFn> {
    Box::new(move |edits| {
        let text = read(edits, rel)?.unwrap();
        write(edits, rel, &text.replace(from, to));
        go(message)
    })
}

fn logging(text: &'static str) -> Box<PlanFn> {
    Box::new(move |edits| {
        let old = read(edits, LOG)?.unwrap();
        write(edits, LOG, &format!("{old}\n## {text}\n- {text}\n"));
        go("log")
    })
}

fn writing(message: &'static str, rel: &'static str, text: &'static str) -> Box<PlanFn> {
    Box::new(move |edits| {
        let path = edits.root.join(rel);
        edits.write(&path, text.as_bytes().to_vec())?;
        go(message)
    })
}

fn dropping(rel: &'static str) -> Box<PlanFn> {
    Box::new(move |edits| {
        remove(edits, rel);
        go("drop")
    })
}

// ── 올리기 ──────────────────────────────────────────────────────────────────

#[test]
fn a_new_ticket_goes_up_while_a_round_is_being_edited() {
    let w = World::new();
    w.a.put(ROUND, "round\n\nediting\n");
    let (result, errors) = w.a.push(&mut *new("x"));
    assert_eq!(result.unwrap(), Some(w.a.head().trim().to_string()));
    assert_eq!((w.a.status(), errors.as_str()), (vec![ROUND_EDITING.to_string()], ""));
    assert_eq!(w.a.head(), w.remote_head());
    assert!(w.a.marker().is_none());
    let left = crate::fs::listed_names(&w.a.home.local_dir.join("tmp")).unwrap();
    assert!(left.is_empty(), "임시 폴더가 남지 않는다: {left:?}");
    assert!(crate::paths::wiki_dir(&w.a.home).join("board.md").exists());
}

#[test]
fn two_pcs_get_different_numbers_and_both_are_on_the_remote() {
    let w = World::new();
    w.a.put(ROUND, "round\n\nediting\n");
    w.b_first("before-push", || new("b"));
    w.a.done(&mut *new("a"));
    let files = w.remote_files();
    assert!(files.contains("T-0003-b.md") && files.contains("T-0004-a.md"), "{files}");
    assert_eq!(w.a.status(), [ROUND_EDITING]);
}

#[test]
fn a_push_that_loses_after_connecting_is_received_and_tried_again() {
    // a 의 push 훅이 b 의 커밋을 올린다. a 는 이미 원격의 끝을 읽은 뒤다.
    let w = World::new();
    w.b.hand_commit();
    let did = w.dir.path().join("did");
    hook(
        &w.a.board().join(".git/hooks/pre-push"),
        &format!(
            "unset GIT_DIR GIT_INDEX_FILE GIT_WORK_TREE GIT_PREFIX\n[ -e '{did}' ] && exit 0\ntouch '{did}'\ngit -C '{}' push -q origin HEAD:main",
            git_path(w.b.board()),
            did = git_path(&did)
        ),
    );
    w.a.put(ROUND, "round\n\nediting\n");
    w.a.done(&mut *new("a"));
    assert!(did.exists());
    assert_eq!(w.a.subjects(), ["new a", "hand", "init"]);
    assert_eq!(w.a.status(), [ROUND_EDITING]);
}

#[test]
fn only_one_pc_claims_a_ticket() {
    let w = World::new();
    w.b_first("before-push", || claim("b"));
    let why = w.a.refused(&mut *claim("a"));
    assert!(why.contains(OPEN1), "{why}");
    assert!(w.a.text(CLAIMED1).unwrap().contains("claimed_by: b"));
    assert!(w.a.status().is_empty());
}

fn refused_leaves_nothing(breaking: impl Fn(&World), says: &str) {
    let w = World::new();
    w.a.put(ROUND, "round\n\nediting\n");
    breaking(&w);
    let before = w.a.state();
    let why = w.a.refused(&mut *new("x"));
    assert!(why.contains(says) && why.contains("바뀐 것은 없다"), "{why}");
    assert_eq!(w.a.state(), before);
    assert!(w.a.marker().is_none());
}

#[test]
fn an_unreachable_remote_leaves_nothing() {
    refused_leaves_nothing(|w| std::fs::rename(w.remote(), w.dir.path().join("gone.git")).unwrap(), "닿지 못했다");
}

#[test]
fn a_remote_refusal_leaves_nothing_and_says_why() {
    refused_leaves_nothing(|w| hook(&w.remote().join("hooks/pre-receive"), "echo '원격 규칙' >&2\nexit 1"), "원격 규칙");
}

#[test]
fn a_user_push_hook_refusal_leaves_nothing_and_says_why() {
    refused_leaves_nothing(|w| hook(&w.a.board().join(".git/hooks/pre-push"), "echo 'secret found' >&2\nexit 1"), "secret found");
}

#[test]
fn a_home_without_a_remote_ends_with_the_commit() {
    let w = World::local();
    w.a.put(ROUND, "round\n\nediting\n");
    let (result, _) = w.a.real(|ctx| push_record(ctx, Place::Board, &mut *new("x")));
    let recorded = result.unwrap().unwrap();
    assert_eq!((recorded.pushed, recorded.note.as_str()), (false, " (원격이 없어 커밋까지)"));
    assert_eq!(w.a.status(), [ROUND_EDITING]);
    assert_eq!(w.a.subjects(), ["new x", "init"]);
}

#[test]
fn an_empty_remote_refuses_and_then_takes_the_first_commit() {
    let dir = PlainDir::new();
    let env = Rc::new(hermetic_env(dir.path()));
    let (a, remote) = (pc_at(dir.path(), &env, "a"), dir.path().join("r.git"));
    bare(&env, &remote);
    init(&env, a.board());
    a.git(&["remote", "add", "origin", &display(&remote)]);
    a.git(&["config", "branch.main.remote", "origin"]);
    a.git(&["config", "branch.main.merge", "refs/heads/main"]);
    a.put("areas.md", "# areas\n");
    let refusal = remote.join("hooks/pre-receive");
    hook(&refusal, "exit 1");
    let why = a.refused(&mut *including("first", &["areas.md"]));
    assert!(why.contains("거절했다") && a.marker().is_none(), "{why}");
    std::fs::remove_file(&refusal).unwrap();
    a.done(&mut *including("first", &["areas.md"]));
    assert_eq!(sh(&env, &remote, &["log", "--format=%s", "main"]), "first\n");
    assert!(a.status().is_empty());
}

#[test]
fn an_unborn_repository_takes_its_first_commits() {
    let dir = PlainDir::new();
    let env = Rc::new(hermetic_env(dir.path()));
    let a = pc_at(dir.path(), &env, "a");
    init(&env, a.board());
    a.put("areas.md", "# areas\n");
    a.put("local.conf", "x\n");
    a.put(".gitignore", "local.conf\n");
    a.put(OPEN1, "one\n");
    a.done(&mut *including("first", &["areas.md"]));
    assert_eq!(a.git(&["ls-tree", "-r", "--name-only", "HEAD"]), "areas.md\n");
    let rest = a.real(|ctx| changed_paths(ctx, Place::Board, None)).0.unwrap();
    a.done(&mut |edits| {
        rest.iter().try_for_each(|path| edits.include(path))?;
        go("rest")
    });
    assert_eq!((a.status(), a.subjects()), (Vec::new(), vec!["rest".to_string(), "first".to_string()]));
    assert!(!a.git(&["ls-files"]).contains("local.conf"));

    let other = pc_at(dir.path(), &env, "c");
    init(&env, other.board());
    other.put("areas.md", "# areas\n");
    other.crashed("bring:after-files", &mut *including("first", &["areas.md"]));
    other.put("b.md", "b\n");
    other.done(&mut *including("next", &["b.md"]));
    assert_eq!((other.status(), other.subjects()), (Vec::new(), vec!["next".to_string(), "first".to_string()]));
}

#[test]
fn an_unwritable_place_stops_before_the_push_and_a_late_one_is_continued() {
    let w = World::new();
    w.a.put(ROUND, "round\n\nediting\n");
    let tip = w.remote_head();
    let blocked = Blocked::new(&w.a.board().join(OPEN1));
    let why = w.a.refused(&mut *claim("a"));
    assert!(why.contains("이 PC 에 쓸 수 없다"), "{why}");
    assert_eq!((w.remote_head(), w.a.status()), (tip.clone(), vec![ROUND_EDITING.to_string()]));
    assert!(w.a.marker().is_none());
    drop(blocked);

    // 올린 뒤에 막히면 알리고, 풀릴 때까지 다음 명령도 멈춘다.
    thread_local!(static HELD: RefCell<Option<Blocked>> = const { RefCell::new(None) });
    let file = w.a.board().join(OPEN1);
    on(w.a.board(), "before-push", move || HELD.with(|held| *held.borrow_mut() = Some(Blocked::new(&file))));
    let notice = w.a.done(&mut *claim("a"));
    assert!(notice.contains("올라갔지만 이 PC 를 맞추지 못했다"), "{notice}");
    assert!(w.a.marker().is_some() && w.remote_head() != tip);
    assert!(w.a.refused(&mut *new("next")).contains("앞 명령의 기록에"));
    HELD.with(|held| held.borrow_mut().take());
    let notice = w.a.done(&mut *new("next"));
    assert!(notice.contains("앞 명령이 올린 기록에 이 PC 를 맞췄다") && notice.contains(" claim"), "{notice}");
    assert!(w.a.text(CLAIMED1).is_some() && w.a.text(OPEN1).is_none() && w.a.marker().is_none());
    assert_eq!(w.a.status(), [ROUND_EDITING]);
}

#[test]
fn an_ignored_file_is_never_pushed() {
    let w = World::new();
    w.a.put(".gitignore", "local.conf\ntickets/draft/\n");
    w.a.done(&mut *including("ignore", &[".gitignore"]));
    let tip = w.a.head();
    w.a.put("local.conf", "secret\n");
    let one = w.a.refused(&mut *including("submit", &["local.conf"]));
    let two = w.a.refused(&mut *writing("draft", "tickets/draft/T-0009-z.md", "z\n"));
    assert!(one.contains("local.conf") && two.contains("T-0009"), "{one}\n{two}");
    assert_eq!((w.remote_head(), w.a.head()), (tip.clone(), tip));
    assert!(w.a.marker().is_none() && w.a.text("tickets/draft/T-0009-z.md").is_none());
    // 이미 커밋된 파일은 무시 규칙에 걸려도 다룬다.
    w.a.done(&mut *promote());
    assert!(w.a.text(OPEN2).is_some() && w.a.status().is_empty());
}

#[test]
fn a_path_that_is_nowhere_is_skipped() {
    let w = World::new();
    w.a.put(ROUND, "round\n\ndone\n");
    w.a.done(&mut *including("submit", &[ROUND, "tickets/rounds/T-0001/09-gone.md"]));
    assert!(w.a.status().is_empty());
}

#[test]
fn nothing_to_change_makes_no_commit_but_an_unsent_commit_goes_up() {
    let w = World::new();
    let real = RealGit::new(&w.env).unwrap();
    let git = Intercept::new(&real);
    assert_eq!(w.a.push_with(&git, &mut *including("submit", &[ROUND])).0.unwrap(), None);
    assert!(!git.calls.borrow().iter().any(|(args, _)| args.iter().any(|arg| arg == "push" || arg == "fetch")), "원격을 오가지 않는다");
    w.a.put(ROUND, "round\n\ndone\n");
    w.a.git(&["commit", "-qam", "hand"]);
    assert_eq!(w.a.push(&mut *including("submit", &[ROUND])).0.unwrap(), None);
    assert_eq!((w.a.head(), w.remote_subjects()), (w.remote_head(), vec!["hand".to_string(), "init".to_string()]));
}

#[test]
fn a_file_someone_else_only_reads_stays_out_of_the_commit() {
    let w = World::new();
    w.a.edit(OPEN1, "body 1", "body 1 by another session");
    w.a.done(&mut |edits| {
        read(edits, OPEN1)?;
        write(edits, "tickets/open/T-0009-n.md", "n\n");
        go("new")
    });
    assert_eq!(w.a.status(), [format!(" M {OPEN1}")]);
    assert!(!w.at_remote(&["show", &format!("main:{OPEN1}")]).contains("another"));
}

#[test]
fn a_push_timeout_asks_the_remote() {
    let prefix: Vec<&str> = GIT_SETTINGS.iter().copied().chain(["push"]).collect();
    // 받아들여진 뒤의 시간 초과: 성공이다.
    let w = World::new();
    let real = RealGit::new(&w.env).unwrap();
    let git = Intercept::new(&real).on(&prefix, |inner, cwd, args| {
        assert_eq!(inner.run(cwd, args, &[], None).unwrap().code, 0);
        timed_out(cwd, args, BOARD_GIT_TIMEOUT)
    });
    assert!(w.a.push_with(&git, &mut *claim("a")).0.unwrap().is_some());
    assert!(w.a.text(CLAIMED1).is_some() && w.a.marker().is_none());
    // 올라가지 않은 시간 초과: 표식을 남기고 종료 1. 다음 명령이 원격을 보고 표식을 버린다.
    let w = World::new();
    let real = RealGit::new(&w.env).unwrap();
    let git = Intercept::new(&real).on(&prefix, |_, cwd, args| timed_out(cwd, args, BOARD_GIT_TIMEOUT));
    let why = w.a.push_with(&git, &mut *claim("a")).0.unwrap_err();
    assert!(why.contains("올라갔는지 모른다: claim"), "{why}");
    assert!(w.a.marker().is_some() && w.a.text(CLAIMED1).is_none() && w.a.status().is_empty());
    w.a.done(&mut *new("next"));
    assert!(w.a.marker().is_none() && w.a.text(OPEN1).is_some());
    // 연결이 끊겨 실패로 끝났지만 원격이 받았다: 다시 올리지 않는다.
    let w = World::new();
    let real = RealGit::new(&w.env).unwrap();
    let git = Intercept::new(&real).on(&prefix, |inner, cwd, args| {
        let output = inner.run(cwd, args, &[], None)?;
        Ok(GitOutput { code: 128, ..output })
    });
    w.a.push_with(&git, &mut *new("x")).0.unwrap();
    assert_eq!(w.remote_subjects(), ["new x", "init"]);
    assert_eq!((w.a.head(), w.a.status()), (w.remote_head(), Vec::new()));
}

/// 원격이 받은 뒤 원격이 사라졌다. 표준 출력은 원격에 따라 ref 의 줄이거나(파일, ssh) `Done` 한 줄뿐이다(http).
#[test]
fn a_push_that_landed_before_the_remote_went_away_keeps_the_marker() {
    let prefix: Vec<&str> = GIT_SETTINGS.iter().copied().chain(["push"]).collect();
    for only_done in [false, true] {
        let w = World::new();
        let real = RealGit::new(&w.env).unwrap();
        let (remote, away) = (w.remote(), w.dir.path().join("away.git"));
        let gone = (remote.clone(), away.clone());
        let git = Intercept::new(&real).on(&prefix, move |inner, cwd, args| {
            let output = inner.run(cwd, args, &[], None)?;
            assert!(output.code == 0 && output.stdout.contains('\t'), "{output:?}");
            std::fs::rename(&gone.0, &gone.1).unwrap();
            let stdout = if only_done { "Done\n".to_string() } else { output.stdout };
            Ok(GitOutput { code: 1, stdout, ..output })
        });
        let why = w.a.push_with(&git, &mut *new("x")).0.unwrap_err();
        assert!(why.contains("올라갔는지 모른다: new x") && !why.contains("바뀐 것은 없다"), "{why}");
        assert!(w.a.marker().is_some() && w.a.status().is_empty());
        std::fs::rename(&away, &remote).unwrap();
        w.a.done(&mut *new("y"));
        assert_eq!(w.remote_subjects(), ["new y", "new x", "init"], "같은 기록이 둘이 되지 않는다");
        assert!(w.a.marker().is_none() && w.a.status().is_empty());
    }
}

/// 전원이 나가 깨진 표식은 멈추고 할 일을 말한다. 스스로 지우지 않는다.
#[test]
fn a_broken_marker_stops_and_says_what_to_do() {
    let w = World::new();
    let marker = record_marker_file(&w.a.home, true);
    for broken in ["", "{}", r#"{"commit": "zz", "base": "", "needs": ""}"#] {
        put(&marker, broken);
        let before = w.a.state();
        let why = w.a.refused(&mut *new("x"));
        assert!(why.contains(&display(&marker)) && why.contains("이 파일을 지우고 다시 부른다"), "{why}");
        assert_eq!((w.a.state(), text_at(&marker).as_deref()), (before, Some(broken)));
    }
    std::fs::remove_file(&marker).unwrap();
    w.a.done(&mut *new("x"));
    assert_eq!(w.remote_subjects(), ["new x", "init"]);
}

#[test]
fn five_losses_in_a_row_stop() {
    let w = World::new();
    let prefix: Vec<&str> = GIT_SETTINGS.iter().copied().chain(["push"]).collect();
    let (b, real) = (w.b.clone(), RealGit::new(&w.env).unwrap());
    let git = Intercept::new(&real).on(&prefix, move |inner, cwd, args| {
        b.done(&mut *new("b"));
        inner.run(cwd, args, &[], None)
    });
    let why = w.a.push_with(&git, &mut *new("a")).0.unwrap_err();
    assert!(why.contains("5번 만에"), "{why}");
    assert!(w.a.marker().is_none() && w.a.status().is_empty());
    assert!(!w.remote_subjects().contains(&"new a".to_string()));
}

#[test]
fn a_ref_lock_left_by_a_killed_git_is_cleared_and_a_live_one_is_waited_for() {
    for name in ["refs/remotes/origin/main", "refs/heads/main", "HEAD"] {
        let w = World::new();
        let old = w.a.head();
        w.a.put(ROUND, "round\n\nediting\n");
        w.a.crashed("after-push", &mut *claim("a"));
        w.a.git(&["update-ref", "refs/remotes/origin/main", old.trim()]);
        let lock = w.a.board().join(".git").join(format!("{name}.lock"));
        std::fs::write(&lock, "").unwrap();
        let notice = w.a.done(&mut *new("next"));
        assert!(notice.contains("끊긴 git 이 남긴 잠금 파일을 치웠다"), "{name}: {notice}");
        assert!(w.a.text(CLAIMED1).is_some() && !lock.exists() && w.a.marker().is_none(), "{name}");
        assert_eq!((w.a.status(), w.a.head()), (vec![ROUND_EDITING.to_string()], w.remote_head()), "{name}");
    }
    // 살아 있는 git 이 쥔 잠금: 풀리기를 기다린다.
    let w = World::new();
    w.b.done(&mut *new("b"));
    let lock = w.a.board().join(".git/refs/remotes/origin/main.lock");
    std::fs::write(&lock, "").unwrap();
    let held = lock.clone();
    let owner = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(700));
        let still_there = held.exists();
        std::fs::remove_file(&held).unwrap();
        still_there
    });
    let notice = w.a.done(&mut *new("a"));
    assert!(owner.join().unwrap() && !notice.contains("치웠다"), "{notice}");
    assert_eq!(w.a.head(), w.remote_head());
}

/// 받기가 다른 git 의 잠금에 걸려 실패했는데, 그 잠금이 이어서 보기 전에 풀렸다. 한 번 더 받는다.
#[test]
fn a_ref_lock_freed_right_after_the_failed_fetch_is_tried_again() {
    let w = World::new();
    w.b.done(&mut *new("b"));
    let lock = w.a.board().join(".git/refs/remotes/origin/main.lock");
    let first = std::cell::Cell::new(true);
    let real = RealGit::new(&w.env).unwrap();
    let prefix: Vec<&str> = GIT_SETTINGS.iter().copied().chain(["fetch"]).collect();
    let git = Intercept::new(&real).on(&prefix, move |inner, cwd, args| {
        if !first.replace(false) {
            return inner.run(cwd, args, &[], None);
        }
        std::fs::write(&lock, "").unwrap();
        let output = inner.run(cwd, args, &[], None)?;
        std::fs::remove_file(&lock).unwrap();
        assert_ne!(output.code, 0, "{output:?}");
        Ok(output)
    });
    w.a.push_with(&git, &mut *new("a")).0.unwrap();
    assert!(w.a.head() == w.remote_head() && w.a.marker().is_none());
}

#[test]
fn an_index_lock_is_not_removed() {
    let w = World::new();
    let lock = w.a.board().join(".git/index.lock");
    std::fs::write(&lock, "").unwrap();
    let notice = w.a.done(&mut *new("x"));
    assert!(notice.contains("index.lock") && lock.exists() && w.a.marker().is_some(), "{notice}");
    std::fs::remove_file(&lock).unwrap();
    w.a.done(&mut *logging("n"));
    assert!(w.a.status().is_empty() && w.a.marker().is_none());
}

// ── 저장소의 상태 ───────────────────────────────────────────────────────────

#[test]
fn an_unfinished_rebase_a_missing_upstream_and_a_missing_identity_stop() {
    let w = World::new();
    std::fs::create_dir_all(w.a.board().join(".git/rebase-merge")).unwrap();
    assert!(w.a.refused(&mut *new("x")).contains("rebase --abort"));
    std::fs::remove_dir(w.a.board().join(".git/rebase-merge")).unwrap();
    w.a.git(&["branch", "--unset-upstream"]);
    let why = w.a.refused(&mut *new("x"));
    assert!(why.contains("push -u origin main"), "{why}");
    w.a.git(&["branch", "-u", "origin/main"]);
    w.a.git(&["config", "user.name", ""]);
    w.a.git(&["config", "user.email", ""]);
    let before = w.a.state();
    let why = w.a.refused(&mut *new("x"));
    assert!(why.contains("커밋을 만들지 못했다"), "{why}");
    assert_eq!(w.a.state(), before);
    assert!(w.a.marker().is_none());
}

#[test]
fn a_detached_board_returns_to_its_branch_only_when_the_branch_has_the_commit() {
    // `git submodule update` 뒤: 브랜치보다 앞선 커밋(추적 ref 에는 있음)에 떨어져 있다.
    let w = World::new();
    w.b.done(&mut *claim("b"));
    w.a.git(&["fetch", "-q"]);
    w.a.git(&["checkout", "-q", "--detach", "origin/main"]);
    w.a.put(ROUND, "round\n\nediting\n");
    w.a.done(&mut *new("x"));
    assert_eq!(w.a.git(&["symbolic-ref", "HEAD"]), "refs/heads/main\n");
    assert_eq!((w.a.status(), w.a.head()), (vec![ROUND_EDITING.to_string()], w.remote_head()));
    // 브랜치보다 뒤진 커밋이면 브랜치의 끝으로 옮긴다.
    w.a.git(&["checkout", "-q", "--detach", "HEAD~1"]);
    w.a.done(&mut *new("y"));
    assert_eq!((w.a.status(), w.a.head()), (vec![ROUND_EDITING.to_string()], w.remote_head()));
    // 어디에도 없는 커밋이면 멈춘다.
    w.a.git(&["checkout", "-q", "--detach"]);
    w.a.hand_commit();
    let before = w.a.state();
    let why = w.a.refused(&mut *new("z"));
    assert!(why.contains("브랜치에서 떨어져 있다"), "{why}");
    assert_eq!(w.a.state(), before);
}

#[test]
fn the_users_git_settings_and_other_branches_are_left_alone() {
    let w = World::new();
    for key in ["rebase.updateRefs", "rebase.autoSquash", "core.safecrlf", "commit.gpgSign", "push.followTags"] {
        w.a.git(&["config", key, "true"]);
    }
    w.a.put("notes.md", "hand\n");
    w.a.git(&["add", "notes.md"]);
    w.a.git(&["-c", "commit.gpgSign=false", "commit", "-q", "-m", "hand"]);
    w.a.git(&["branch", "keep"]);
    w.a.git(&["-c", "tag.gpgSign=false", "tag", "-a", "-m", "t", "v1"]);
    let kept = w.a.git(&["rev-parse", "keep"]);
    w.b.done(&mut *new("b"));
    w.a.done(&mut *new("a"));
    assert_eq!(w.a.git(&["rev-parse", "keep"]), kept);
    assert_eq!(w.at_remote(&["tag"]), "");
    assert!(w.a.status().is_empty());
}

// ── 받기 ────────────────────────────────────────────────────────────────────

#[test]
fn receive_brings_the_remote_and_keeps_edits() {
    let w = World::new();
    w.b.done(&mut *swapping("edit", OPEN1, "body 2", "body 2 by b"));
    w.a.edit(OPEN1, "body 1", "body 1 by a");
    w.a.receive().unwrap();
    let text = w.a.text(OPEN1).unwrap();
    assert!(text.contains("body 1 by a") && text.contains("body 2 by b"), "{text}");
    assert_eq!((w.a.status(), w.a.head()), (vec![format!(" M {OPEN1}")], w.remote_head()));
    w.a.receive().unwrap();
    std::fs::rename(w.remote(), w.dir.path().join("gone.git")).unwrap();
    assert!(w.a.receive().unwrap_err().contains("닿지 못했다"));
    World::local().a.receive().unwrap();
}

#[test]
fn another_sessions_same_line_stops_and_the_owners_push_marks_it() {
    let w = World::new();
    w.b.done(&mut *swapping("edit", OPEN1, "body 1", "body 1 by b"));
    w.a.edit(OPEN1, "body 1", "body 1 by a");
    let before = (w.a.status(), w.a.head(), w.a.text(OPEN1));
    let why = w.a.refused(&mut *new("x"));
    assert!(why.contains(&format!("{OPEN1} (같은 줄)")), "{why}");
    assert_eq!((w.a.status(), w.a.head(), w.a.text(OPEN1)), before);
    // 그 파일을 올리는 명령은 겹친 곳을 표시하고 멈춘다.
    let why = w.a.refused(&mut *including("submit", &[OPEN1]));
    let text = w.a.text(OPEN1).unwrap();
    assert!(why.contains("겹친 곳을 파일에 표시했다"), "{why}");
    assert!(text.contains("body 1 by a") && text.contains("body 1 by b") && text.contains("<<<<<<< 이 PC 의 글"), "{text}");
    // 표시가 남은 채로는 올리지 않는다.
    assert!(w.a.refused(&mut *including("submit", &[OPEN1])).contains("표시가 남아 있다"));
    w.a.put(OPEN1, "---\nid: T-0001\nstatus: open\n---\nbody 1 by a and b\n");
    w.a.done(&mut *including("submit", &[OPEN1]));
    assert_eq!((w.a.status(), w.a.head()), (Vec::new(), w.remote_head()));
}

#[test]
fn both_log_entries_stay() {
    let w = World::new();
    w.b.done(&mut *logging("B"));
    w.a.done(&mut *logging("A"));
    let text = w.a.text(LOG).unwrap();
    assert!(text.contains("## A") && text.contains("## B"), "{text}");
    assert_eq!(text, w.at_remote(&["show", "main:log/current.md"]));
}

#[test]
fn edits_follow_a_ticket_that_moved() {
    let w = World::new();
    w.b.done(&mut *claim("b"));
    w.a.edit(OPEN1, "body 2", "body 2 by a");
    w.a.done(&mut *new("x"));
    let text = w.a.text(CLAIMED1).unwrap();
    assert!(text.contains("claimed_by: b") && text.contains("body 2 by a"), "{text}");
    assert!(w.a.text(OPEN1).is_none());
    assert_eq!(w.a.status(), [format!(" M {CLAIMED1}")]);
}

#[test]
fn edits_made_during_the_push_stay() {
    let w = World::new();
    w.a.put(DRAFT2, FILLED);
    let a = w.a.clone();
    on(w.a.board(), "before-push", move || a.edit(DRAFT2, "the done", "the done, more"));
    w.a.done(&mut *promote());
    let text = w.a.text(OPEN2).unwrap();
    assert!(text.contains("status: open") && text.contains("the done, more"), "{text}");
    assert!(w.a.text(DRAFT2).is_none());
    assert_eq!(w.a.status(), [format!(" M {OPEN2}")]);
    // 같은 줄이면 두 글을 그 파일에 남기고 종료 0 이다. 다음 명령이 다시 표시하지 않는다.
    let w = World::new();
    let a = w.a.clone();
    on(w.a.board(), "before-push", move || a.edit(OPEN1, "status: open", "status: hand"));
    let notice = w.a.done(&mut *claim("a"));
    let text = w.a.text(CLAIMED1).unwrap();
    assert!(notice.contains("겹친 곳을 파일에 표시했다") && text.contains("status: hand") && text.contains("status: claimed"), "{notice}\n{text}");
    w.a.done(&mut *new("after"));
    assert_eq!(w.a.text(CLAIMED1).unwrap(), text);
}

#[test]
fn an_edit_saved_between_the_comparison_and_the_replacement_stays() {
    for point in ["bring:before-files", "bring:after-one-file"] {
        for own in [true, false] {
            let w = World::new();
            w.a.edit(OPEN1, "body 1", "body 1 first");
            let a = w.a.clone();
            on(w.a.board(), point, move || a.edit(OPEN1, "body 2", "body 2 later"));
            if own {
                w.a.done(&mut *claim("a"));
            } else {
                w.b.done(&mut *claim("b"));
                w.a.done(&mut *new("x"));
            }
            let text = w.a.text(CLAIMED1).unwrap();
            assert!(text.contains("status: claimed") && text.contains("body 1 first") && text.contains("body 2 later"), "{point} {own}: {text}");
            assert!(w.a.text(OPEN1).is_none() && w.a.marker().is_none());
            assert_eq!(w.a.status(), [format!(" M {CLAIMED1}")], "{point} {own}");
        }
    }
    // 자리가 그대로인 파일.
    let w = World::new();
    w.b.done(&mut *swapping("b", OPEN1, "body 1", "body 1 by b"));
    let a = w.a.clone();
    on(w.a.board(), "bring:before-files", move || a.edit(OPEN1, "body 2", "body 2 later"));
    w.a.done(&mut *new("x"));
    let text = w.a.text(OPEN1).unwrap();
    assert!(text.contains("body 1 by b") && text.contains("body 2 later"), "{text}");
    assert_eq!(w.a.status(), [format!(" M {OPEN1}")]);
}

#[test]
fn unsent_commits_are_replayed_and_a_conflict_stops() {
    let w = World::new();
    w.a.hand_commit();
    w.a.put(ROUND, "round\n\nediting\n");
    w.b.done(&mut *new("b"));
    w.a.done(&mut *new("a"));
    assert_eq!(w.a.subjects(), ["new a", "hand", "new b", "init"]);
    assert_eq!((w.a.status(), w.remote_subjects()), (vec![ROUND_EDITING.to_string()], w.a.subjects()));

    let w = World::new();
    w.a.edit(OPEN1, "body 1", "hand");
    w.a.git(&["commit", "-qam", "hand"]);
    w.b.done(&mut *swapping("edit", OPEN1, "body 1", "by b"));
    let before = (w.a.head(), w.a.status());
    let why = w.a.refused(&mut *new("x"));
    assert!(why.contains(OPEN1) && why.contains("rebase --autostash origin/main"), "{why}");
    assert_eq!((w.a.head(), w.a.status()), before);
    assert_eq!(lines(&w.a.git(&["worktree", "list"])).len(), 1);
}

#[test]
fn staged_files_stay_staged_and_a_touched_file_is_received() {
    let w = World::new();
    w.a.put("staged.md", "s\n");
    w.a.git(&["add", "staged.md"]);
    w.b.done(&mut *claim("b"));
    let file = std::fs::File::options().write(true).open(w.a.board().join(OPEN1)).unwrap();
    file.set_modified(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1)).unwrap();
    drop(file);
    w.a.done(&mut *new("x"));
    assert_eq!(w.a.status(), ["A  staged.md"]);
}

#[test]
fn receiving_changes_nothing_when_a_file_cannot_be_written() {
    let w = World::new();
    w.b.done(&mut *claim("b"));
    w.b.done(&mut *logging("B"));
    let before = (w.a.status(), w.a.head(), w.a.text(LOG));
    let blocked = Blocked::new(&w.a.board().join(OPEN1));
    let why = w.a.refused(&mut *writing("draft", "notes/n.md", "n\n"));
    drop(blocked);
    assert!(why.contains("이 PC 에 쓸 수 없다"), "{why}");
    assert_eq!((w.a.status(), w.a.head(), w.a.text(LOG)), before);
}

#[test]
fn an_ignored_local_file_is_not_overwritten() {
    let w = World::new();
    w.a.put(".git/info/exclude", "local.conf\n");
    w.a.put("local.conf", "mine\n");
    w.b.done(&mut *writing("conf", "local.conf", "theirs\n"));
    let why = w.a.refused(&mut *new("x"));
    assert!(why.contains("local.conf"), "{why}");
    assert_eq!(w.a.text("local.conf").unwrap(), "mine\n");
}

#[test]
fn a_file_and_a_folder_that_trade_places_stop_before_any_change() {
    for (first, then) in [("docs", "docs/x.md"), ("docs/x.md", "docs")] {
        let w = World::new();
        w.a.put(first, "one\n");
        w.a.done(&mut *including("one", &[first]));
        w.b.done(&mut *new("g"));
        w.b.done(&mut *dropping(first));
        w.b.put(then, "two\n");
        w.b.done(&mut *including("two", &[then]));
        w.a.put(ROUND, "round\n\nediting\n");
        let before = (w.a.head(), w.a.text(first), w.a.status());
        let why = w.a.refused(&mut *new("x"));
        assert!(why.contains("파일과 폴더가 바뀐다") && why.contains("docs"), "{why}");
        assert_eq!((w.a.head(), w.a.text(first), w.a.status()), before, "{first} -> {then}");
    }
}

#[test]
fn a_removal_removes_the_file_but_not_an_edited_one() {
    let w = World::new();
    w.b.done(&mut *dropping(DRAFT2));
    w.a.done(&mut *new("x"));
    for pc in [&w.a, &w.b] {
        assert!(!pc.board().join("tickets/draft").exists() && pc.status().is_empty());
    }
    let w = World::new();
    w.a.put(DRAFT2, FILLED);
    w.b.done(&mut *dropping(DRAFT2));
    let why = w.a.refused(&mut *new("x"));
    assert!(why.contains(&format!("{DRAFT2} (원격이 지움)")), "{why}");
    assert_eq!((w.a.text(DRAFT2).unwrap(), w.a.status()), (FILLED.to_string(), vec![format!(" M {DRAFT2}")]));
}

#[test]
fn a_round_is_not_mixed_with_another_tickets_round() {
    const OTHER: &str = "tickets/rounds/T-0050/01-developer.md";
    let w = World::new();
    w.b.done(&mut *moving("swap", ROUND, OTHER, Vec::new()));
    w.a.put(ROUND, "round\n\nmy text\n");
    let before = (w.a.status(), w.a.head());
    let why = w.a.refused(&mut *new("x"));
    assert!(why.contains(ROUND) && w.a.text(OTHER).is_none(), "{why}");
    assert_eq!((w.a.status(), w.a.head()), before);
    let why = w.a.refused(&mut *including("submit", &[ROUND]));
    assert!(why.contains("원격이 지운 파일이다"), "{why}");
    assert_eq!((w.a.text(ROUND).unwrap().as_str(), w.a.text(OTHER).unwrap().as_str()), ("round\n\nmy text\n", "round\n\nempty\n"));
    assert_eq!(w.a.status(), [format!("?? {ROUND}")]);
    w.a.done(&mut *including("submit", &[ROUND]));
    assert!(w.a.status().is_empty() && w.a.text(OTHER).unwrap() == "round\n\nempty\n");
}

#[test]
fn two_tickets_with_the_same_tail_are_not_guessed() {
    const ONE: &str = "tickets/open/T-0005-x.md";
    const TWO: &str = "tickets/open/T-0006-x.md";
    let w = World::new();
    w.b.put(ONE, "id: T-0005\n\none\n\nend\n");
    w.b.put(TWO, "id: T-0006\n\ntwo\n\nend\n");
    w.b.done(&mut *including("two", &[ONE, TWO]));
    w.a.receive().unwrap();
    w.a.edit(ONE, "one", "one by a");
    w.b.done(&mut |edits| {
        for (old, new) in [(ONE, "tickets/open/T-0105-x.md"), (TWO, "tickets/open/T-0106-x.md")] {
            let text = read(edits, old)?.unwrap();
            remove(edits, old);
            write(edits, new, &text);
        }
        go("renumber")
    });
    let before = (w.a.status(), w.a.head());
    let why = w.a.refused(&mut *new("y"));
    assert!(why.contains(ONE), "{why}");
    assert_eq!((w.a.status(), w.a.head()), before);
}

/// 이름을 빼기 앞에서 다음 초가 되기를 기다리는 git.
struct WaitsBeforeRemoval<'a>(RealGit<'a>);

fn wait_for_the_next_second() {
    let passed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_millis();
    std::thread::sleep(Duration::from_millis(u64::from(1010 - passed)));
}

impl GitRunner for WaitsBeforeRemoval<'_> {
    fn run(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>) -> Result<GitOutput, GitError> {
        if args.contains(&"--force-remove") {
            wait_for_the_next_second();
        }
        self.0.run(cwd, args, env_add, timeout)
    }
}

/// 이름을 바꾼 파일과 길이가 같은 글로 바꾼 파일이 한 커밋에 있다. Windows 의 git 처럼 크기와 초 단위 시각만 견주게 하고, 이름을 빼는 동안 초가
/// 바뀌게 한다.
#[test]
fn an_edit_of_the_same_length_is_not_missed_beside_a_rename() {
    let w = World::with(false, &[("core.checkStat", "minimal"), ("core.trustctime", "false")]);
    let mut edits = Edits::in_repo(w.a.board());
    let (moved, log) = (read(&mut edits, OPEN1).unwrap().unwrap(), read(&mut edits, LOG).unwrap().unwrap());
    remove(&mut edits, OPEN1);
    write(&mut edits, "tickets/open/T-0101-a.md", &moved);
    write(&mut edits, LOG, &log.replace("- x", "- y"));
    let tmp = PlainDir::new();
    wait_for_the_next_second();
    let made = make_commit(&WaitsBeforeRemoval(RealGit::new(&w.a.env).unwrap()), tmp.path(), "renumber", &edits).unwrap().unwrap();
    assert!(w.a.git(&["show", &format!("{}:{LOG}", made.commit)]).contains("- y"));
}

#[test]
fn a_prefix_that_only_changes_case_keeps_the_file_and_the_edits() {
    const OLD: [&str; 3] = ["tickets/open/T-pay-001-p.md", "tickets/rounds/T-pay-001/01-dev.md", "tickets/rounds/T-0007/01-dev.md"];
    const NEW: [&str; 3] = ["tickets/open/T-PAY-001-p.md", "tickets/rounds/T-PAY-001/01-dev.md", "tickets/rounds/T-0107/01-dev.md"];
    let w = World::new();
    w.b.put(OLD[0], "id: T-pay-001\n\none\n");
    w.b.put(OLD[1], "r\n");
    w.b.put(OLD[2], "r\n");
    w.b.put("tickets/open/T-0007-q.md", "q\n");
    w.b.done(&mut *including("add", &[OLD[0], OLD[1], OLD[2], "tickets/open/T-0007-q.md"]));
    w.a.receive().unwrap();
    w.a.edit(OLD[0], "one", "one, editing");
    w.b.done(&mut |edits| {
        for (old, new) in OLD.iter().zip(NEW).chain([(&"tickets/open/T-0007-q.md", "tickets/open/T-0107-q.md")]) {
            let text = read(edits, old)?.unwrap();
            remove(edits, old);
            write(edits, new, &text.replace("T-pay", "T-PAY"));
        }
        go("case")
    });
    w.a.done(&mut *new("y"));
    let text = w.a.text(NEW[0]).unwrap();
    assert!(text.contains("id: T-PAY-001") && text.contains("one, editing"), "{text}");
    assert_eq!((w.a.status(), w.b.status()), (vec![format!(" M {}", NEW[0])], Vec::new()));
    for pc in [&w.a, &w.b] {
        let mut folders = crate::fs::listed_names(&pc.board().join("tickets/rounds")).unwrap();
        folders.sort();
        assert_eq!(folders, ["T-0001", "T-0107", "T-PAY-001"], "옛 라운드 폴더가 남지 않는다");
        let names = crate::fs::listed_names(&pc.board().join("tickets/open")).unwrap();
        assert_eq!(names.iter().filter(|name| name.to_lowercase().starts_with("t-pay")).collect::<Vec<_>>(), ["T-PAY-001-p.md"]);
    }
}

#[test]
fn crlf_checkouts_merge_by_content() {
    let w = World::with(true, &[("core.autocrlf", "true")]);
    w.b.put("notes.txt", "one\r\n\r\nmid\r\n\r\ntwo\r\n");
    w.b.done(&mut *including("txt", &["notes.txt"]));
    w.a.receive().unwrap();
    w.a.edit("notes.txt", "one", "one by a");
    w.b.done(&mut *swapping("txt2", "notes.txt", "two", "two by b"));
    w.a.done(&mut *new("y"));
    let text = w.a.text("notes.txt").unwrap();
    assert!(text.contains("one by a\r\n") && text.contains("two by b\r\n") && !text.contains("\r\r"), "{text:?}");
    assert_eq!(w.at_remote(&["cat-file", "blob", "main:notes.txt"]), "one\n\nmid\n\ntwo by b\n");
}

#[cfg(unix)]
#[test]
fn links_and_executable_bits_are_carried_and_a_link_is_never_followed() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let w = World::new();
    let (link, run) = (w.b.board().join("link"), w.b.board().join("run.sh"));
    symlink("log", &link).unwrap();
    hook(&run, "");
    w.b.done(&mut *including("add", &["link", "run.sh"]));
    w.a.receive().unwrap();
    w.b.done(&mut *swapping("run", "run.sh", "#!/bin/sh\n", "#!/bin/sh\necho x\n"));
    std::fs::remove_file(&link).unwrap();
    symlink("tickets", &link).unwrap();
    w.b.done(&mut *including("link2", &["link"]));
    w.a.receive().unwrap();
    assert_eq!(std::fs::metadata(w.a.board().join("run.sh")).unwrap().permissions().mode() & 0o111, 0o111);
    let mine = w.a.board().join("link");
    assert_eq!(std::fs::read_link(&mine).unwrap(), Path::new("tickets"));
    assert!(w.a.status().is_empty());
    // 양쪽이 링크를 고쳤다. 합치지 않고, 링크 너머의 파일을 건드리지 않는다.
    let outside = w.dir.path().join("outside.txt");
    std::fs::write(&outside, "keep\n").unwrap();
    std::fs::remove_file(&link).unwrap();
    symlink("log", &link).unwrap();
    w.b.done(&mut *including("link3", &["link"]));
    std::fs::remove_file(&mine).unwrap();
    symlink(&outside, &mine).unwrap();
    let why = w.a.refused(&mut *new("y"));
    assert!(why.contains("link (링크)"), "{why}");
    assert_eq!((std::fs::read_to_string(&outside).unwrap().as_str(), std::fs::read_link(&mine).unwrap()), ("keep\n", outside));
    // 엔진이 고칠 파일이 링크면 그 너머에 쓰지 않는다.
    let why = w.a.refused(&mut *writing("link", "link", "x\n"));
    assert!(why.contains("링크다"), "{why}");
}

#[test]
fn a_pointer_of_a_hidden_submodule_goes_up_and_only_the_index_follows() {
    // 엔진은 board 하위 저장소에 `ignore = all` 을 걸어 둔다.
    let w = World::new();
    let sub = w.dir.path().join("sub");
    init(&w.env, &sub);
    let turn = |text: &str| {
        put(&sub.join("x"), text);
        sh(&w.env, &sub, &["add", "-A"]);
        sh(&w.env, &sub, &["commit", "-q", "-m", text]);
        sh(&w.env, &sub, &["rev-parse", "HEAD"]).trim().to_string()
    };
    let one = turn("1");
    for pc in [&w.a, &w.b] {
        pc.git(&["config", "submodule.board.ignore", "all"]);
    }
    clone(&w.env, &sub, &w.a.board().join("board"));
    w.a.put(".gitmodules", &format!("[submodule \"board\"]\n\tpath = board\n\turl = {}\n\tignore = all\n", git_path(&sub)));
    w.a.done(&mut *including("pointer", &[".gitmodules", "board"]));
    w.b.receive().unwrap();
    w.b.git(&["-c", "protocol.file.allow=always", "submodule", "update", "-q", "--init"]);
    let two = turn("2");
    sh(&w.env, &w.a.board().join("board"), &["pull", "-q"]);
    w.a.done(&mut *including("pointer2", &["board"]));
    w.b.put(ROUND, "round\n\nediting\n");
    w.b.done(&mut *new("h"));
    for pc in [&w.a, &w.b] {
        assert!(pc.git(&["ls-files", "-s", "board"]).contains(&two));
        assert!(pc.git(&["ls-tree", "HEAD", "board"]).contains(&two));
        assert_eq!(pc.git(&["diff", "--cached", "--name-only", "--ignore-submodules=none"]), "");
    }
    assert!(w.at_remote(&["ls-tree", "main", "board"]).contains(&two));
    assert_eq!(sh(&w.env, &w.b.board().join("board"), &["rev-parse", "HEAD"]).trim(), one, "이 PC 의 board 는 그대로다");
    assert_eq!(w.b.status(), [ROUND_EDITING]);
}

// ── 사람의 커밋과 겹침 ──────────────────────────────────────────────────────

#[test]
fn a_commit_made_by_hand_during_the_push_stays() {
    let w = World::new();
    w.a.put(ROUND, "round\n\nediting\n");
    let a = w.a.clone();
    on(w.a.board(), "before-push", move || a.hand_commit());
    w.a.done(&mut *claim("a"));
    assert!(w.a.subjects().contains(&"hand".to_string()) && w.a.text(CLAIMED1).is_some());
    assert_eq!(w.a.status(), [ROUND_EDITING]);
    w.a.done(&mut *new("next"));
    assert_eq!(w.remote_subjects(), ["new next", "hand", "claim", "init"]);

    let w = World::local();
    let a = w.a.clone();
    on(w.a.board(), "pending", move || a.hand_commit());
    w.a.done(&mut *claim("a"));
    assert_eq!((w.a.subjects(), w.a.status()), (["claim", "hand", "init"].map(String::from).to_vec(), Vec::new()));
    assert!(w.a.marker().is_none());
}

#[test]
fn a_plan_that_stops_after_a_hand_commit_leaves_no_marker() {
    // 원격 없는 홈에서 다시 짠 plan 이 멈추면 앞 커밋의 표식이 다음 명령에 적용되면 안 된다.
    let w = World::local();
    let a = w.a.clone();
    on(w.a.board(), "pending", move || {
        a.edit(OPEN1, "body 1", "hand");
        a.git(&["mv", OPEN1, "tickets/open/T-0001-moved.md"]);
        a.git(&["commit", "-qam", "hand"]);
    });
    assert!(w.a.refused(&mut *claim("a")).contains(OPEN1));
    assert!(w.a.marker().is_none());
    w.a.done(&mut *new("next"));
    assert!(w.a.text(CLAIMED1).is_none());
}

// ── 끊김 ────────────────────────────────────────────────────────────────────

/// 끊긴 뒤 고침과 다음 명령까지. 올라간 것이면 새 글, 아니면 옛 글이고 고치던 글은 언제나 남는다.
fn interrupted_then_continued(plan: fn() -> Box<PlanFn>, editing: &str, moved_to: Option<&'static str>, more_from: &'static str) {
    for remote in [true, false] {
        for point in points(remote) {
            for more in [false, true] {
                let case = format!("{point} 원격={remote} 더고침={more}");
                let w = World::with(remote, &[]);
                w.a.put(DRAFT2, FILLED);
                w.a.put(ROUND, "round\n\nfirst text\n\nend\n");
                w.a.may_crash(point, &mut *plan());
                let done = !remote || !matches!(point, "pending" | "before-push");
                let more_to = format!("{more_from}, more");
                if more {
                    let here = moved_to.filter(|to| w.a.text(to).is_some()).unwrap_or(editing);
                    w.a.edit(here, more_from, &more_to);
                }
                w.a.done(&mut *new("next"));
                let (old, moved) = (w.a.text(editing), moved_to.and_then(|to| w.a.text(to)));
                let now = if done && moved_to.is_some() { moved.clone() } else { old.clone() }.unwrap_or_else(|| panic!("{case}"));
                assert!(now.contains(more_from) && now.contains(&more_to) == more, "{case}: {now}");
                assert_eq!(old.is_some() && moved.is_some(), false, "{case}: 두 자리에 남지 않는다");
                assert!(w.a.marker().is_none(), "{case}");
                let dirty = w.a.status();
                let place = if done { moved_to.unwrap_or(editing) } else { editing };
                let expected = more || (!done && editing != LOG);
                assert_eq!(dirty.contains(&format!(" M {place}")), expected, "{case}: {dirty:?}");
                assert!(dirty.iter().all(|line| line.starts_with(" M ")), "{case}: {dirty:?}");
                assert_eq!(w.a.subjects().len(), if done { 3 } else { 2 }, "{case}");
                if remote {
                    assert_eq!(w.a.head(), w.remote_head(), "{case}");
                }
            }
        }
    }
}

#[test]
fn an_interrupted_promotion_is_continued() {
    interrupted_then_continued(promote, DRAFT2, Some(OPEN2), "the done");
}

#[test]
fn an_interrupted_round_push_is_continued() {
    interrupted_then_continued(|| including("submit", &[ROUND]), ROUND, None, "first text");
}

#[test]
fn an_interrupted_log_entry_is_continued() {
    interrupted_then_continued(|| logging("one"), LOG, None, "- x");
}

#[test]
fn an_interrupted_receive_is_continued() {
    for point in BRING_POINTS {
        for unsent in [false, true] {
            let case = format!("{point} 올리지 않은 커밋={unsent}");
            let w = World::new();
            w.b.done(&mut *claim("b"));
            w.b.done(&mut *logging("B"));
            if unsent {
                w.a.hand_commit();
            }
            w.a.edit(OPEN1, "body 2", "body 2 by a");
            w.a.edit(LOG, "- x", "- x by a");
            w.a.crashed(point, &mut *new("lost"));
            let here = if w.a.text(CLAIMED1).is_some() { CLAIMED1 } else { OPEN1 };
            w.a.edit(here, "body 2 by a", "body 2 by a, more");
            w.a.done(&mut *new("next"));
            let (text, log) = (w.a.text(CLAIMED1).unwrap(), w.a.text(LOG).unwrap());
            assert!(text.contains("claimed_by: b") && text.contains("body 2 by a, more"), "{case}: {text}");
            assert!(log.contains("## B") && log.contains("- x by a"), "{case}: {log}");
            assert!(w.a.text(OPEN1).is_none(), "{case}");
            assert_eq!(w.a.status(), [format!(" M {LOG}"), format!(" M {CLAIMED1}")], "{case}");
            assert_eq!(w.a.text("notes.md").is_some(), unsent, "{case}");
        }
    }
}

#[test]
fn an_edit_of_the_old_place_after_an_interruption_follows_to_the_new_one() {
    for more in [false, true] {
        let w = World::new();
        w.b.done(&mut *claim("b"));
        if more {
            w.a.edit(OPEN1, "body 1", "body 1 first");
        }
        w.a.crashed("bring:after-one-file", &mut *new("x"));
        w.a.edit(OPEN1, "body 2", "body 2 later");
        w.a.done(&mut *new("x"));
        let text = w.a.text(CLAIMED1).unwrap();
        assert!(text.contains("claimed_by: b") && text.contains("body 2 later") && text.contains("body 1 first") == more, "{text}");
        assert!(w.a.text(OPEN1).is_none());
        assert_eq!(w.a.status(), [format!(" M {CLAIMED1}")]);
    }
    // 같은 줄이면 새 자리 파일 하나에 표시한다.
    let w = World::new();
    w.a.crashed("bring:after-one-file", &mut *claim("a"));
    w.a.edit(OPEN1, "status: open", "status: mine");
    w.a.done(&mut *new("x"));
    let text = w.a.text(CLAIMED1).unwrap();
    assert_eq!(text.matches("<<<<<<<").count(), 1, "{text}");
    assert!(text.contains("status: mine") && text.contains("status: claimed") && w.a.text(OPEN1).is_none());
}

#[test]
fn an_interruption_while_marking_does_not_stack_marks() {
    let w = World::new();
    let a = w.a.clone();
    on(w.a.board(), "after-push", move || a.edit(OPEN1, "status: open", "status: mine"));
    w.a.crashed("bring:after-files", &mut *claim("a"));
    w.a.done(&mut *new("x"));
    let text = w.a.text(CLAIMED1).unwrap();
    assert_eq!(text.matches("<<<<<<<").count(), 1, "{text}");
    assert!(text.contains("status: mine") && text.contains("status: claimed") && w.a.marker().is_none());
}

#[test]
fn an_interrupted_replay_leaves_no_worktree() {
    let w = World::new();
    w.a.hand_commit();
    w.b.done(&mut *new("b"));
    w.a.crashed("rebase", &mut *new("a"));
    assert_eq!(lines(&w.a.git(&["worktree", "list"])).len(), 2);
    w.a.done(&mut *new("a"));
    assert_eq!(w.a.subjects(), ["new a", "hand", "new b", "init"]);
    assert_eq!(lines(&w.a.git(&["worktree", "list"])).len(), 1);
    assert!(w.a.status().is_empty());
}

#[test]
fn an_interruption_while_asking_for_write_access_leaves_no_file() {
    let w = World::new();
    w.a.crashed("probe", &mut *claim("a"));
    assert!(w.a.status().is_empty(), "{:?}", w.a.status());
    w.a.done(&mut *claim("a"));
    assert!(w.a.text(CLAIMED1).is_some() && w.a.status().is_empty());
}

#[test]
fn a_hand_commit_after_an_interruption_does_not_stop_the_next_command() {
    for point in points(true) {
        let w = World::new();
        w.a.crashed(point, &mut *claim("a"));
        w.a.hand_commit();
        w.a.done(&mut *new("next"));
        assert!(w.a.status().is_empty() && w.a.text("notes.md").is_some(), "{point}");
        assert_eq!(w.a.head(), w.remote_head(), "{point}");
    }
    for point in points(false) {
        let w = World::local();
        w.a.put(ROUND, "round\n\nediting\n");
        w.a.crashed(point, &mut *claim("a"));
        w.a.hand_commit();
        w.a.done(&mut *new("next"));
        let mut subjects = lines(&w.a.git(&["log", "--no-merges", "--format=%s"]));
        subjects.sort();
        assert_eq!(subjects, ["claim", "hand", "init", "new next"], "{point}");
        assert!(w.a.text(CLAIMED1).is_some() && w.a.text(OPEN1).is_none() && w.a.marker().is_none(), "{point}");
        assert_eq!(w.a.status(), [ROUND_EDITING], "{point}");
    }
}

#[test]
fn everything_committed_by_hand_after_an_interruption_does_not_stop_the_next_command() {
    for remote in [true, false] {
        for point in BRING_POINTS {
            let w = World::with(remote, &[]);
            w.a.put(ROUND, "round\n\nediting\n");
            w.a.crashed(point, &mut *claim("a"));
            w.a.git(&["add", "-A"]);
            w.a.git(&["commit", "-q", "-m", "all"]);
            // 겹치면 한 번 알리고 그다음 명령은 이어 간다.
            if w.a.push(&mut *new("next")).0.is_err() {
                w.a.done(&mut *new("next2"));
            }
            assert!(w.a.marker().is_none() && w.a.status().is_empty(), "{remote} {point}");
            assert!(w.a.text(ROUND).unwrap().contains("editing") && w.a.text(CLAIMED1).is_some(), "{remote} {point}");
            assert!(w.a.subjects().contains(&"all".to_string()), "{remote} {point}");
        }
    }
}

#[test]
fn a_commit_that_overlaps_a_later_hand_commit_is_reported_once() {
    let w = World::local();
    w.a.put(ROUND, "round\n\nediting\n");
    w.a.crashed("pending", &mut *claim("a"));
    let left = w.a.marker().unwrap().commit;
    w.a.edit(OPEN1, "status: open", "status: open # hand");
    w.a.git(&["commit", "-q", "-m", "hand", "--", OPEN1]);
    let why = w.a.refused(&mut *new("next"));
    assert!(why.contains(&left[..7]) && why.contains("T-0001-a.md") && why.contains("cherry-pick"), "{why}");
    w.a.done(&mut *new("next"));
    assert_eq!(w.a.subjects(), ["new next", "hand", "init"]);
    assert!(w.a.text(OPEN1).unwrap().contains("# hand") && w.a.marker().is_none());
    assert_eq!(w.a.status(), [ROUND_EDITING]);
}

#[test]
fn a_marker_whose_commit_git_has_cleaned_up_is_dropped() {
    let w = World::new();
    w.a.crashed("after-push", &mut *claim("a"));
    let left = w.a.marker().unwrap().commit;
    w.a.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    w.a.git(&["reflog", "expire", "--expire=now", "--all"]);
    w.a.git(&["prune", "--expire=now"]);
    let notice = w.a.done(&mut *new("x"));
    assert!(notice.contains(&left[..7]), "{notice}");
    assert!(w.a.marker().is_none() && w.a.text(CLAIMED1).is_some() && w.a.status().is_empty());
    assert_eq!(w.a.head(), w.remote_head());
}

#[test]
fn a_temporary_folder_of_an_earlier_run_is_removed_and_its_name_is_not_reused() {
    let w = World::new();
    w.a.crashed("before-push", &mut *claim("a"));
    let tmp = w.a.home.local_dir.join("tmp");
    let first = crate::fs::listed_names(&tmp).unwrap();
    assert_eq!(first.len(), 1);
    std::fs::create_dir(tmp.join("prompt-1")).unwrap();
    let (seen, tmp2) = (Rc::new(RefCell::new(Vec::new())), tmp.clone());
    let out = seen.clone();
    on(w.a.board(), "before-push", move || *out.borrow_mut() = crate::fs::listed_names(&tmp2).unwrap());
    w.a.done(&mut *new("x"));
    assert_eq!(seen.borrow().len(), 2, "{seen:?}");
    assert_eq!(crate::fs::listed_names(&tmp).unwrap(), ["prompt-1"], "남의 임시 폴더는 두고 자기 것은 지운다");
}

// ── board 와 PM 홈을 함께 ───────────────────────────────────────────────────

const DOC: &str = "wiki/state.md";
const HOME_LOG: &str = "wiki/log.md";

/// 쓰던 글을 앞 커밋으로 따로 두는 고침.
fn fixing() -> Box<PlanFn> {
    Box::new(|edits| {
        edits.keep_drafts_apart();
        swapping("edit", OPEN1, "body 1", "fixed")(edits)
    })
}

/// 고침의 커밋에는 고친 줄만 들고 쓰던 글은 그 앞 커밋에 든다. 쓰던 글이 없으면 커밋은 하나다.
#[test]
fn a_fix_keeps_the_draft_in_its_own_commit() {
    let w = World::new();
    w.a.edit(OPEN1, "body 2", "draft");
    w.a.put(ROUND, "round\n\nediting\n");
    let fixed = w.a.push(&mut *fixing()).0.unwrap().unwrap();
    assert_eq!((w.remote_subjects(), w.a.head().trim()), (vec!["edit".to_string(), DRAFTS_MESSAGE.into(), "init".into()], fixed.as_str()));
    assert_eq!(w.a.status(), [ROUND_EDITING], "다른 파일의 쓰던 글은 올리지 않는다");
    let changes = w.a.real(|ctx| commit_changes(ctx, Place::Board, &fixed)).0.unwrap();
    let [change] = changes.as_slice() else { panic!("파일 하나다") };
    let (before, after) = (change.before.as_deref().unwrap(), change.after.as_deref().unwrap());
    assert!(before.contains("body 1\n\ndraft") && after == before.replace("body 1", "fixed"), "{before}{after}");
    // 바뀔 것이 없는 고침은 쓰던 글도 올리지 않는다.
    w.a.edit(OPEN1, "draft", "draft 2");
    assert_eq!(w.a.push(&mut *fixing()).0.unwrap(), None);
    assert_eq!(w.a.status().len(), 2);
    let plain = World::new();
    plain.a.done(&mut *fixing());
    assert_eq!(plain.remote_subjects(), ["edit", "init"]);
}

#[test]
fn an_interrupted_fix_with_a_draft_is_continued() {
    for remote in [true, false] {
        for point in points(remote) {
            let w = World::with(remote, &[]);
            w.a.edit(OPEN1, "body 2", "draft");
            w.a.crashed(point, &mut *fixing());
            w.a.done(&mut *new("next"));
            let done = !remote || !matches!(point, "pending" | "before-push");
            let text = w.a.text(OPEN1).unwrap();
            assert!(text.contains("draft") && text.contains("fixed") == done, "{point} 원격={remote}: {text}");
            assert_eq!(w.a.status().is_empty(), done, "{point} 원격={remote}");
            assert!(w.a.marker().is_none());
            assert_eq!(w.a.subjects().len(), if done { 4 } else { 2 }, "{point} 원격={remote}");
        }
    }
}

/// board 와 PM 홈이 저마다 저장소이고 원격도 저마다인 배치.
struct Homes {
    w: World,
}

impl Homes {
    fn new(remote: bool) -> Homes {
        let w = World::with(remote, &[]);
        let root = &w.a.root().to_path_buf();
        init(&w.env, root);
        put(&root.join(".gitignore"), "/.project_manager/\n");
        put(&root.join(DOC), "# state\n\nT-0001 now\n\nother\n\nend\n");
        put(&root.join(HOME_LOG), "# log\n\n## T-0001 made\n- x\n");
        sh(&w.env, root, &["add", "-A"]);
        sh(&w.env, root, &["commit", "-q", "-m", "init"]);
        let homes = Homes { w };
        if remote {
            let (w, b) = (&homes.w, homes.w.b.root());
            bare(&w.env, &homes.remote());
            sh(&w.env, root, &["remote", "add", "origin", &display(&homes.remote())]);
            sh(&w.env, root, &["push", "-q", "-u", "origin", "main"]);
            init(&w.env, b);
            sh(&w.env, b, &["remote", "add", "origin", &display(&homes.remote())]);
            sh(&w.env, b, &["fetch", "-q"]);
            sh(&w.env, b, &["checkout", "-q", "-B", "main", "origin/main"]);
        }
        homes
    }

    fn remote(&self) -> PathBuf {
        self.w.dir.path().join("h.git")
    }

    fn remote_head(&self) -> String {
        sh(&self.w.env, &self.remote(), &["rev-parse", "main"])
    }
}

impl Pc {
    fn home_git(&self, args: &[&str]) -> String {
        sh(&self.env, self.root(), args)
    }

    fn home_status(&self) -> Vec<String> {
        lines(&self.home_git(&["status", "--porcelain", "-uall"]))
    }

    fn home_text(&self, rel: &str) -> String {
        text_at(&self.root().join(rel)).unwrap()
    }

    fn home_edit(&self, rel: &str, from: &str, to: &str) {
        put(&self.root().join(rel), &self.home_text(rel).replace(from, to));
    }

    fn docs(&self) -> String {
        self.home_text(DOC) + &self.home_text(HOME_LOG)
    }

    /// `T-NNNN` 을 모두 `T-PAY-NNN` 으로.
    fn rename(&self) -> (Result<Option<String>, String>, String) {
        let board = self.board().to_path_buf();
        let root = self.root().to_path_buf();
        self.real(|ctx| {
            let mut board_plan = |edits: &mut Edits| {
                let mut names = BTreeMap::new();
                for rel in files_under(&board, "tickets") {
                    let Some(old) = rel.split('/').find(|part| part.starts_with("T-") && part[2..6].bytes().all(|byte| byte.is_ascii_digit())) else { continue };
                    let old = old[..6].to_string();
                    let new = format!("T-PAY-{}", &old[3..]);
                    let text = read(edits, &rel)?.unwrap();
                    remove(edits, &rel);
                    write(edits, &rel.replace(&old, &new), &text.replace(&old, &new));
                    names.insert(old, new);
                }
                Ok(Planned::Go { message: "rename".to_string(), done: names })
            };
            let mut home_plan = |names: &BTreeMap<String, String>, edits: &mut Edits| {
                for rel in [DOC, HOME_LOG] {
                    let path = root.join(rel);
                    let old = String::from_utf8(edits.read(&path)?.unwrap()).unwrap();
                    let new = names.iter().fold(old.clone(), |text, (old, new)| text.replace(old, new));
                    if new != old {
                        edits.write(&path, new.into_bytes())?;
                    }
                }
                Ok(())
            };
            Ok(push_board_and_home(ctx, &mut board_plan, &mut home_plan)?.expect("멈추지 않는 plan").commit)
        })
    }

    fn home_log(&self, text: &str) -> Ran {
        let (path, text) = (self.root().join(HOME_LOG), text.to_string());
        self.push_to(Place::Home, &mut move |edits| {
            let old = String::from_utf8(edits.read(&path)?.unwrap()).unwrap();
            edits.write(&path, format!("{old}\n## {text}\n- y\n").into_bytes())?;
            go("log")
        })
    }

    fn rename_crashed(&self, root: &Path, point: &str) {
        crash_at(root, point);
        assert!(catch_unwind(AssertUnwindSafe(|| self.rename())).is_err(), "{point} 에서 끊겨야 한다");
        HOOKS.with(|hooks| hooks.borrow_mut().clear());
    }

    fn all_new(&self) -> bool {
        let tickets = files_under(self.board(), "tickets");
        tickets.iter().all(|rel| rel.contains("T-PAY-") || rel.ends_with("-next.md")) && !self.docs().contains("T-0001") && self.docs().contains("T-PAY-001")
    }

    fn all_old(&self) -> bool {
        self.text(OPEN1).is_some() && self.docs().contains("T-0001") && !self.docs().contains("T-PAY")
    }
}

fn files_under(root: &Path, folder: &str) -> Vec<String> {
    let mut found = Vec::new();
    for name in crate::fs::listed_names(&root.join(folder)).unwrap() {
        let rel = format!("{folder}/{name}");
        if root.join(&rel).is_dir() { found.extend(files_under(root, &rel)) } else { found.push(rel) }
    }
    found.sort();
    found
}

#[test]
fn a_rename_changes_both_repositories_and_keeps_edits() {
    let h = Homes::new(true);
    let a = &h.w.a;
    a.home_edit(DOC, "other", "other, editing");
    a.put(ROUND, "round\n\nediting\n");
    a.rename().0.unwrap();
    assert!(a.all_new() && a.home_text(DOC).contains("other, editing"), "{}", a.docs());
    assert!(a.marker().is_none() && a.home_marker().is_none());
    assert_eq!((a.head(), a.home_git(&["rev-parse", "HEAD"])), (h.w.remote_head(), h.remote_head()));
    // PM 홈의 커밋에는 짝인 board 의 커밋이 적힌다.
    assert_eq!(a.home_git(&["log", "-1", "--format=%B"]).trim(), format!("rename\n\n{}", pair_line(a.head().trim())));
}

#[test]
fn a_rename_changes_nothing_when_either_side_cannot_be_written_or_reached() {
    let h = Homes::new(true);
    let a = &h.w.a;
    let before = (a.state(), a.home_status(), h.w.remote_head(), h.remote_head());
    let blocked = Blocked::new(&a.root().join(DOC));
    let why = a.rename().0.unwrap_err();
    drop(blocked);
    assert!(why.contains("이 PC 에 쓸 수 없다"), "{why}");
    assert_eq!((a.state(), a.home_status(), h.w.remote_head(), h.remote_head()), before);
    std::fs::rename(h.w.remote(), h.w.dir.path().join("gone.git")).unwrap();
    assert!(a.rename().0.unwrap_err().contains("닿지 못했다"));
    assert!(a.all_old() && a.marker().is_none() && a.home_marker().is_none());
    assert!(a.status().is_empty() && a.home_status().is_empty());
}

#[test]
fn a_rename_whose_home_remote_is_away_keeps_the_commit_for_the_next_push() {
    let h = Homes::new(true);
    let (a, away) = (&h.w.a, h.w.dir.path().join("gone.git"));
    std::fs::rename(h.remote(), &away).unwrap();
    let (result, notice) = a.rename();
    result.unwrap();
    assert!(notice.contains("PM 홈은 이 PC 에 커밋까지"), "{notice}");
    assert!(a.all_new() && a.home_marker().is_none() && a.home_status().is_empty());
    std::fs::rename(&away, h.remote()).unwrap();
    h.w.b.home_log("b").0.unwrap();
    a.home_log("next").0.unwrap();
    assert_eq!(lines(&sh(&h.w.env, &h.remote(), &["log", "--format=%s", "main"])), ["log", "rename", "log", "init"]);
}

#[test]
fn a_rename_also_renames_what_arrived_meanwhile() {
    let h = Homes::new(true);
    let (a, b) = (&h.w.a, h.w.b.clone());
    h.w.b_first("before-push", || new("late"));
    on(a.root(), "before-push", move || {
        b.home_log("T-0001 again").0.unwrap();
    });
    a.rename().0.unwrap();
    assert!(a.all_new() && a.text("tickets/open/T-PAY-003-late.md").is_some(), "{}", a.docs());
    assert!(a.home_text(HOME_LOG).contains("## T-PAY-001 again"));
    assert_eq!(a.home_git(&["rev-parse", "HEAD"]), h.remote_head());
    assert!(a.status().is_empty() && a.home_status().is_empty());
}

#[test]
fn edits_on_another_pc_follow_the_new_numbers() {
    let h = Homes::new(true);
    let b = &h.w.b;
    b.put(DRAFT2, FILLED);
    b.put(ROUND, "round\n\nediting\n");
    b.home_edit(DOC, "other", "other by b");
    h.w.a.rename().0.unwrap();
    b.done(&mut *new("next"));
    b.home_log("next").0.unwrap();
    let (moved, turned) = ("tickets/draft/T-PAY-002-d.md", "tickets/rounds/T-PAY-001/01-developer.md");
    let text = b.text(moved).unwrap();
    assert!(text.contains("id: T-PAY-002") && text.contains("the goal"), "{text}");
    assert_eq!(b.text(turned).unwrap(), "round\n\nediting\n");
    assert!(b.text(DRAFT2).is_none() && b.text(ROUND).is_none());
    assert_eq!(b.status(), [format!(" M {moved}"), format!(" M {turned}")]);
    assert!(b.home_text(DOC).contains("other by b") && b.home_text(DOC).contains("T-PAY-001 now"));
}

#[test]
fn a_rename_interrupted_anywhere_leaves_both_new_or_both_old() {
    for remote in [true, false] {
        let mut places: Vec<(bool, &str)> = points(remote).into_iter().map(|point| (true, point)).collect();
        places.extend([(false, "both:home-marked"), (true, "both:board-done")]);
        places.extend(points(remote).into_iter().filter(|point| *point != "pending").map(|point| (false, point)));
        for (at_board, point) in places {
            let case = format!("원격={remote} board={at_board} {point}");
            let h = Homes::new(remote);
            let a = &h.w.a;
            a.home_edit(DOC, "other", "other, editing");
            a.rename_crashed(if at_board { a.board() } else { a.root() }, point);
            a.home_edit(DOC, "end", "end, more");
            a.done(&mut *new("next"));
            let (result, errors) = a.home_log("next");
            result.unwrap_or_else(|why| panic!("{case}: {why}\n{errors}"));
            let sent = !(point == "both:home-marked" || at_board && remote && matches!(point, "pending" | "before-push"));
            assert!(if sent { a.all_new() } else { a.all_old() }, "{case}: {}", a.docs());
            let text = a.home_text(DOC);
            assert!(text.contains("other, editing") && text.contains("end, more"), "{case}: {text}");
            assert!(a.marker().is_none() && a.home_marker().is_none(), "{case}");
            assert_eq!((a.status(), a.home_status()), (Vec::new(), vec![format!(" M {DOC}")]), "{case}");
        }
    }
}

#[test]
fn hand_commits_after_an_interrupted_rename_do_not_split_the_repositories() {
    // PM 홈에만, 그리고 원격이 없는 두 저장소 모두에 사람이 커밋했다.
    for (remote, at_board, point) in [
        (true, true, "both:board-done"),
        (true, false, "bring:after-one-file"),
        (true, false, "bring:after-files"),
        (false, true, "pending"),
        (false, true, "bring:after-one-file"),
        (false, true, "both:board-done"),
    ] {
        let case = format!("원격={remote} board={at_board} {point}");
        let h = Homes::new(remote);
        let a = &h.w.a;
        a.rename_crashed(if at_board { a.board() } else { a.root() }, point);
        hand_commit(&a.env, a.root());
        if !remote {
            a.hand_commit();
            a.done(&mut *new("next"));
        }
        a.home_log("next").0.unwrap_or_else(|why| panic!("{case}: {why}"));
        assert!(a.all_new(), "{case}: {}", a.docs());
        assert!(a.home_status().is_empty() && a.status().is_empty(), "{case}");
        assert_eq!(text_at(&a.root().join("notes.md")).unwrap(), "hand\n", "{case}");
        if remote {
            assert_eq!(a.home_git(&["rev-parse", "HEAD"]), h.remote_head(), "{case}");
        }
    }
    // 올라갔지만 추적 ref 를 옮기기 전에 끊기고 사람이 board 에 커밋했다.
    let h = Homes::new(true);
    let a = &h.w.a;
    let old = a.head();
    a.rename_crashed(a.board(), "after-push");
    a.git(&["update-ref", "refs/remotes/origin/main", old.trim()]);
    a.hand_commit();
    a.home_log("next").0.unwrap();
    assert!(!a.docs().contains("T-0001") && a.docs().contains("T-PAY-001 now") && a.home_marker().is_none());
}

#[test]
fn a_home_part_that_overlaps_a_hand_commit_is_reported_once() {
    let h = Homes::new(true);
    let a = &h.w.a;
    a.rename_crashed(a.board(), "both:board-done");
    let left = a.home_marker().unwrap().commit;
    a.home_edit(DOC, "T-0001 now", "T-0001 later");
    a.home_git(&["commit", "-qm", "hand", "--", DOC]);
    let why = a.home_log("next").0.unwrap_err();
    assert!(why.contains(&left[..7]) && why.contains(DOC), "{why}");
    a.home_log("next").0.unwrap();
    assert!(a.home_text(DOC).contains("T-0001 later") && a.home_status().is_empty() && a.home_marker().is_none());
    assert_eq!(a.home_git(&["rev-parse", "HEAD"]), h.remote_head());
}

// ── board 를 떼지 않은 홈과 홈의 종류 ───────────────────────────────────────

/// board 를 떼지 않은 홈 하나. `wiki/tickets` 와 log 가 한 저장소에 있다.
fn whole_home(dir: &Path, env: &Rc<Env>, name: &str) -> Pc {
    let root = dir.join(name);
    std::fs::create_dir_all(root.join(".project_manager/wiki/tickets")).unwrap();
    let home = crate::paths::home_at(&root, None, None).unwrap();
    Pc { env: env.clone(), home }
}

/// board 를 떼지 않은 홈의 board 기록은 PM 홈 저장소의 표식에 남는다.
#[test]
fn a_pending_record_of_an_unsplit_home_is_found() {
    let dir = PlainDir::new();
    let env = Rc::new(hermetic_env(dir.path()));
    let remote = dir.path().join("home.git");
    bare(&env, &remote);
    let a = whole_home(dir.path(), &env, "a");
    init(&env, a.root());
    put(&a.root().join(".gitignore"), ".local/\nboard.md\n");
    a.home_git(&["add", "-A"]);
    a.home_git(&["commit", "-qm", "init"]);
    a.home_git(&["remote", "add", "origin", &display(&remote)]);
    a.home_git(&["push", "-q", "-u", "origin", "main"]);
    let note = a.root().join(".project_manager/wiki/tickets/note.md");
    let mut plan = |edits: &mut Edits| edits.write(&note, b"x\n".to_vec()).and_then(|()| go("note"));
    let waiting = || a.real(|ctx| record_pending(ctx, Place::Board)).0.unwrap();
    assert!(!waiting());
    let real = RealGit::new(&env).unwrap();
    let prefix: Vec<&str> = GIT_SETTINGS.iter().copied().chain(["push"]).collect();
    let git = Intercept::new(&real).on(&prefix, |_, cwd, args| timed_out(cwd, args, BOARD_GIT_TIMEOUT));
    assert!(a.push_with(&git, &mut plan).0.unwrap_err().contains("올라갔는지 모른다"));
    assert!(waiting());
    a.push(&mut plan).0.unwrap();
    assert!(!waiting());
}

#[test]
fn a_home_that_is_a_registered_code_repository_is_never_pushed() {
    let dir = PlainDir::new();
    let env = Rc::new(hermetic_env(dir.path()));
    let remote = dir.path().join("shop.git");
    bare(&env, &remote);
    let a = whole_home(dir.path(), &env, "a");
    init(&env, a.root());
    put(&a.root().join(".gitignore"), ".local/\nboard.md\n");
    put(&a.root().join("src/main.rs"), "code\n");
    a.home_git(&["add", "-A"]);
    a.home_git(&["commit", "-qm", "code"]);
    a.home_git(&["remote", "add", "origin", &display(&remote)]);
    a.home_git(&["push", "-q", "-u", "origin", "main"]);
    a.home_edit("src/main.rs", "code", "unpushed code");
    a.home_git(&["commit", "-qam", "work"]);
    let areas = crate::paths::areas_file(&a.home).unwrap();
    let row = format!("| repo | git |\n|---|---|\n| shop | {} |\n", display(&remote));
    let other = format!("| repo | git |\n|---|---|\n| other | {}x |\n", display(&remote));
    // 이 쓰기가 등록하는 행도 본다.
    let (result, _) = a.real(|ctx| {
        push_record(ctx, Place::Board, &mut |edits| {
            edits.write(&areas, row.clone().into_bytes())?;
            go("areas")
        })
    });
    let recorded = result.unwrap().unwrap();
    assert_eq!((recorded.pushed, recorded.note.as_str()), (false, " (홈이 등록된 저장소 shop 이라 커밋까지)"));
    a.real(|ctx| receive(ctx, Place::Home)).0.unwrap();
    assert_eq!(sh(&env, &remote, &["log", "--format=%s", "main"]), "code\n");
    // 자기 저장소를 가리키는 행이 없으면 PM 홈이라 올린다.
    std::fs::write(&areas, other).unwrap();
    let recorded = a.real(|ctx| push_record(ctx, Place::Board, &mut |edits| edits.include(&areas).and_then(|()| go("areas2")))).0.unwrap().unwrap();
    assert!(recorded.pushed && recorded.note.is_empty());
    assert_eq!(sh(&env, &remote, &["log", "--format=%s", "main"]), "areas2\nareas\nwork\ncode\n");
}

#[test]
fn a_home_outside_git_or_off_its_branch_stops() {
    let dir = PlainDir::new();
    let env = Rc::new(hermetic_env(dir.path()));
    let a = whole_home(dir.path(), &env, "a");
    let file = a.root().join(".project_manager/wiki/tickets/x.md");
    let mut plan = |edits: &mut Edits| edits.write(&file, b"x\n".to_vec()).and_then(|()| go("x"));
    assert!(a.push(&mut plan).0.unwrap_err().contains(crate::areas_store::HOME_GIT_RULE));
    init(&env, a.root());
    a.home_git(&["commit", "-qm", "init", "--allow-empty"]);
    a.home_git(&["checkout", "-q", "--detach"]);
    let why = a.push(&mut plan).0.unwrap_err();
    assert!(why.contains("브랜치에서 떨어져 있다"), "{why}");
    assert!(!file.exists());
    // board 를 떼지 않은 홈은 두 몫이 커밋 하나다.
    a.home_git(&["switch", "-q", "main"]);
    let doc = a.root().join(DOC);
    let both = a.real(|ctx| {
        push_board_and_home(ctx, &mut plan, &mut |(), edits| edits.write(&doc, b"doc\n".to_vec()))
    });
    assert!(both.0.unwrap().unwrap().commit.is_some());
    assert_eq!(a.home_git(&["show", "--name-only", "--format=", "HEAD"]), ".project_manager/wiki/tickets/x.md\nwiki/state.md\n");
}

#[test]
fn a_ticket_must_be_on_the_remote_exactly_once() {
    let w = World::new();
    // 목록은 한 번 읽고 번호마다 본다.
    let shared = w.a.real(shared_tickets).0.unwrap();
    let check = |id: &str| w.a.real(|ctx| shared.require(ctx, id)).0.unwrap();
    check("T-0001").unwrap();
    w.a.put("tickets/open/T-0009-hand.md", "---\nid: T-0009\n---\n");
    let why = check("T-0009").unwrap_err();
    assert!(why.contains("T-0009 은 원격에 없다") && why.contains("pm board new '<제목>'"), "{why}");
    w.a.put("tickets/claimed/T-0001-copy.md", "---\nid: T-0001\n---\n");
    let why = check("T-0001").unwrap_err();
    assert!(why.contains("T-0001-a.md") && why.contains("T-0001-copy.md"), "{why}");
    let local = World::local();
    assert!(local.a.real(|ctx| shared_tickets(ctx)?.require(ctx, "T-0009")).0.unwrap().unwrap_err().contains("커밋에 없다"));
}

/// 커밋한 적이 없는 파일을 옮기면 옛 파일이 남지 않는다. 끊겨도 다음 명령이 지운다.
#[test]
fn a_moved_file_that_was_never_committed_leaves_nothing_behind() {
    let (from, to) = ("ideas/open/0001-x.md", "ideas/promoted/0001-x.md");
    for point in [None, Some("bring:before-files"), Some("bring:after-files")] {
        let w = World::new();
        w.a.put(from, "idea\n");
        let (old, new) = (w.a.board().join(from), w.a.board().join(to));
        let mut plan = |edits: &mut Edits| {
            let bytes = edits.read(&old)?.expect("옮길 파일");
            edits.remove(&old)?;
            edits.write(&new, bytes)?;
            go("move")
        };
        match point {
            None => drop(w.a.done(&mut plan)),
            Some(point) => {
                w.a.crashed(point, &mut plan);
                w.a.receive().unwrap();
            }
        }
        assert_eq!((w.a.text(from), w.a.text(to).as_deref()), (None, Some("idea\n")), "{point:?}");
        assert!(w.a.status().is_empty(), "{point:?}: {:?}", w.a.status());
        assert!(w.remote_files().contains(to) && !w.remote_files().contains(from));
    }
}

#[test]
fn changed_paths_follow_git_status() {
    let w = World::new();
    w.a.put(ROUND, "round\n\nediting\n");
    w.a.put("notes.md", "n\n");
    let list = |among: Option<Vec<PathBuf>>| w.a.real(|ctx| changed_paths(ctx, Place::Board, among.as_deref())).0.unwrap();
    assert_eq!(list(None), [w.a.board().join(ROUND), w.a.board().join("notes.md")]);
    assert_eq!(list(Some(vec![w.a.board().join("notes.md"), w.a.board().join(OPEN1)])), [w.a.board().join("notes.md")]);
    assert!(list(Some(Vec::new())).is_empty());
}

#[test]
fn only_the_commit_being_pushed_passes_the_home_hook() {
    let h = Homes::new(true);
    let a = h.w.a.clone();
    let seen = Rc::new(RefCell::new(None));
    let out = seen.clone();
    let me = a.clone();
    on(a.root(), "before-push", move || {
        let commit = me.home_marker().unwrap().commit;
        *out.borrow_mut() = Some((is_own_push(&me.home, &commit).map_err(told).unwrap(), is_own_push(&me.home, "0123456").map_err(told).unwrap()));
    });
    a.home_log("x").0.unwrap();
    assert_eq!(*seen.borrow(), Some((true, false)));
    assert!(!is_own_push(&a.home, a.home_git(&["rev-parse", "HEAD"]).trim()).map_err(told).unwrap());
}

// ── 이 PC 의 기록까지 바꾸는 이름 바꾸기 ─────────────────────────────────────

const HERE_POINTS: [&str; 7] =
    ["here:before", "here:one-aside", "here:set-aside", "here:listed", "here:after-one-folder", "here:after-one-file", "here:replaced"];
const TODO: &str = r#"{"next_id": 2, "todos": [{"id": 1, "text": "T-0001 보기", "created": "2026-12-01T00:00:00+00:00"}]}"#;

fn swapped(text: &str) -> String {
    text.replace("T-0001", "T-X").replace("T-0002", "T-0001").replace("T-X", "T-0002")
}

impl Pc {
    fn local(&self, rel: &str) -> PathBuf {
        self.home.local_dir.join(rel)
    }

    /// 두 티켓을 맡은 세션 하나와 편지, 할 일.
    fn seed_local(&self) {
        let work = |ticket: &str| format!(r#"{{"message": 1, "ticket": "{ticket}", "role": "developer", "covers": ["T-0001"], "round": "{ticket}/01-developer.md", "commits": [], "since": "t"}}"#);
        let row = r#""formerly": [], "task": "main", "harness": "claude", "session": "s", "opened_by": "pm", "mail_to": 1, "read_to": 1, "woke_to": 1, "joined": "t""#;
        put(&self.local("worktree-leases.json"), &format!(
            r#"{{"tasks": [{{"name": "main"}}], "sessions": [{{"id": 1, "name": "developer", "work": [{}, {}], {row}}}]}}"#,
            work("T-0001"),
            work("T-0002").replace("\"message\": 1", "\"message\": 2")
        ));
        put(&self.local("mail.jsonl"), "{\"n\": 1, \"at\": \"t\", \"kind\": \"assign\", \"from\": null, \"to\": 1, \"names\": [\"\", \"developer\"], \"session\": null, \"tickets\": [\"T-0001\"], \"rounds\": [], \"text\": \"T-0001-a.md 와 T-0002\"}\n");
        put(&self.local("tasks/main/todo.json"), TODO);
        for ticket in ["T-0001", "T-0002"] {
            put(&crate::paths::ticket_tmp_dir(&self.home, ticket).join("log.txt"), ticket);
        }
        put(&self.root().join("notes.local.md"), "T-0001 은 내 메모\n");
    }

    /// `T-0001` 과 `T-0002` 의 번호를 맞바꾼다.
    fn swap(&self) -> (Result<Option<String>, String>, String) {
        self.swap_with(true)
    }

    /// `docs` 가 거짓이면 PM 홈의 문서에 그 번호가 없는 것처럼 board 와 이 PC 의 기록만 바꾼다.
    fn swap_with(&self, docs: bool) -> (Result<Option<String>, String>, String) {
        let (board, root) = (self.board().to_path_buf(), self.root().to_path_buf());
        let ids = vec![("T-0001".to_string(), "T-0002".to_string()), ("T-0002".to_string(), "T-0001".to_string())];
        self.real(|ctx| {
            let mut board_plan = |edits: &mut Edits| {
                let mut texts = Vec::new();
                for rel in files_under(&board, "tickets") {
                    texts.push((swapped(&rel), swapped(&read(edits, &rel)?.unwrap())));
                    remove(edits, &rel);
                }
                texts.iter().for_each(|(rel, text)| write(edits, rel, text));
                let stems = vec![("T-0001".to_string(), "T-0001-a".to_string())];
                let here = Here { ids: ids.clone(), stems, docs: vec!["notes.local.md".into()], ..Here::default() };
                edits.rename_here("맞바꿈".to_string(), here);
                go("swap")
            };
            let mut home_plan = |_: &(), edits: &mut Edits| {
                for rel in [DOC, HOME_LOG].into_iter().filter(|_| docs) {
                    let path = root.join(rel);
                    let old = String::from_utf8(edits.read(&path)?.unwrap()).unwrap();
                    edits.write(&path, swapped(&old).into_bytes())?;
                }
                Ok(())
            };
            Ok(push_board_and_home(ctx, &mut board_plan, &mut home_plan)?.expect("멈추지 않는 plan").commit)
        })
    }

    fn crash<T>(&self, root: &Path, point: &str, body: impl FnOnce() -> T) -> bool {
        crash_at(root, point);
        let crashed = catch_unwind(AssertUnwindSafe(body)).is_err();
        HOOKS.with(|hooks| hooks.borrow_mut().clear());
        crashed
    }

    /// 저장소 둘과 이 PC 의 기록이 저마다 새것인가. 섞였으면 그 자리에서 실패한다.
    fn swapped_sides(&self, case: &str) -> Vec<bool> {
        let new_board = text_at(&self.board().join("tickets/open/T-0002-a.md"));
        if let Some(text) = &new_board {
            assert!(text.contains("id: T-0002") && self.text(OPEN1).is_none() && self.text("tickets/rounds/T-0002/01-developer.md").is_some(), "{case}");
        }
        let docs = self.docs();
        assert_eq!(docs.contains("T-0002 now"), docs.contains("## T-0002 made"), "{case}: {docs}");
        let texts = |rel: &str| text_at(&self.local(rel)).unwrap();
        let first = pm_pycompat::pyjson::loads(&texts("worktree-leases.json")).unwrap();
        let JValue::Arr(rows) = first.get("sessions").unwrap() else { panic!() };
        let JValue::Arr(works) = rows[0].get("work").unwrap() else { panic!() };
        let of = |index: usize, key: &str| works[index].get(key).and_then(JValue::as_str).unwrap().to_string();
        let new_work = of(0, "ticket") == "T-0002";
        assert_eq!((of(1, "ticket"), of(0, "round")), if new_work { ("T-0001".into(), "T-0002/01-developer.md".into()) } else { ("T-0002".into(), "T-0001/01-developer.md".into()) }, "{case}");
        let mail = texts("mail.jsonl");
        assert_eq!(mail.contains("T-0002-a.md 와 T-0001"), mail.contains(r#""tickets": ["T-0002"]"#), "{case}: {mail}");
        // 폴더는 티켓을 따라간다. 안의 글은 그대로다.
        let mut folders: Vec<String> = crate::fs::listed_names(&self.local("tmp")).unwrap().into_iter().filter(|name| name.starts_with("T-")).collect();
        folders.sort();
        assert_eq!(folders, ["T-0001", "T-0002"], "{case}");
        let held: Vec<String> = folders.iter().map(|id| text_at(&crate::paths::ticket_tmp_dir(&self.home, id).join("log.txt")).unwrap()).collect();
        assert_ne!(held[0], held[1], "{case}");
        vec![
            new_board.is_some(),
            docs.contains("T-0002 now"),
            new_work,
            mail.contains("T-0002-a.md"),
            texts("tasks/main/todo.json").contains("T-0002 보기"),
            text_at(&self.root().join("notes.local.md")).unwrap().starts_with("T-0002"),
            held[0] == "T-0002",
        ]
    }

    fn resume(&self, ask: bool) -> Option<String> {
        let (said, errors) = self.real(|ctx| resume_rename(ctx, ask));
        said.unwrap_or_else(|why| panic!("{why}\n{errors}"))
    }
}

impl Homes {
    fn swapping(remote: bool) -> Homes {
        let h = Homes::new(remote);
        put(&h.w.a.root().join(".git/info/exclude"), "notes.local.md\n");
        h.w.a.seed_local();
        h
    }
}

/// 다음에 도는 것. 명령의 진입, 진입 없는 쓰기, 기록만 읽는 훅.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Next {
    Entry,
    Write,
    Hook,
}

/// 맞바꾸다 어디서 끊겨도 모두 새것이거나 모두 옛것이다. 이은 명령은 제 일을 하지 않고, 그 다음 명령은 한다.
#[test]
fn a_swap_interrupted_anywhere_ends_all_new_or_all_old() {
    for remote in [true, false] {
        let mut places: Vec<(bool, &str)> = points(remote).into_iter().map(|point| (true, point)).collect();
        places.extend([(false, "both:home-marked"), (true, "both:board-done")]);
        places.extend(HERE_POINTS.map(|point| (false, point)));
        places.extend(points(remote).into_iter().filter(|point| *point != "pending").map(|point| (false, point)));
        for (at_board, point) in places {
            // 훅은 이 PC 의 기록을 쓰다 끊긴 때에만 다르게 돈다.
            let nexts = [Next::Entry, Next::Write, Next::Hook];
            for next in nexts.into_iter().filter(|next| *next != Next::Hook || point.starts_with("here:")) {
                let case = format!("원격={remote} board={at_board} {point} {next:?}");
                let h = Homes::swapping(remote);
                let a = &h.w.a;
                assert!(a.crash(if at_board { a.board() } else { a.root() }, point, || a.swap()), "{case}");
                let sent = !(point == "both:home-marked" || at_board && remote && matches!(point, "pending" | "before-push"));
                let mut told = Vec::new();
                match next {
                    Next::Entry => told.extend(a.resume(true)),
                    Next::Write => told.extend(a.push(&mut *new("early")).0.err()),
                    Next::Hook => {
                        crate::pool_store::read_records(&a.home).unwrap();
                        told.extend(a.push(&mut *new("early")).0.err());
                    }
                }
                assert_eq!(told.len(), usize::from(sent), "{case}: {told:?}");
                assert!(told.iter().all(|text| text.contains("맞바꿈")), "{case}: {told:?}");
                if next != Next::Entry {
                    assert_eq!(files_under(a.board(), "tickets").iter().any(|rel| rel.contains("early")), !sent, "{case}: 이은 명령은 돌지 않는다");
                }
                assert_eq!(a.resume(true), None, "{case}: 한 번만 알린다");
                a.home_log("next").0.unwrap_or_else(|why| panic!("{case}: {why}"));
                assert_eq!(a.swapped_sides(&case), [sent; 7], "{case}");
                assert!(!record_marker_file(&a.home, true).exists() && !record_marker_file(&a.home, false).exists(), "{case}");
                assert!(a.status().is_empty() && a.home_status().is_empty(), "{case}: {:?}", (a.status(), a.home_status()));
            }
        }
    }
}

/// 잇는 도중 다시 끊겨도 같다.
#[test]
fn a_resumed_swap_can_be_interrupted_again() {
    for (at_board, first) in [(true, "after-push"), (false, "here:listed"), (false, "here:after-one-file"), (true, "both:board-done")] {
        for (board_again, again) in HERE_POINTS.map(|point| (false, point)).into_iter().chain([(true, "bring:after-one-file"), (false, "bring:after-one-file")]) {
            let case = format!("{first} 뒤 {again}");
            let h = Homes::swapping(true);
            let a = &h.w.a;
            assert!(a.crash(if at_board { a.board() } else { a.root() }, first, || a.swap()), "{case}");
            let _some_points_are_not_passed_again = a.crash(if board_again { a.board() } else { a.root() }, again, || a.resume(true));
            a.resume(true);
            a.home_log("next").0.unwrap_or_else(|why| panic!("{case}: {why}"));
            assert_eq!(a.swapped_sides(&case), [true; 7], "{case}");
        }
    }
}

/// 원격에 묻지 않는 쪽은 정해졌는지 모르면 그대로 둔다. 도는 명령을 기다리지 않는다. 원격이 돌아오면 모두 한쪽으로 끝난다.
#[test]
fn an_undecided_swap_waits_for_the_remote() {
    let h = Homes::swapping(true);
    let a = &h.w.a;
    assert!(a.crash(a.board(), "before-push", || a.swap()));
    assert_eq!(a.resume(false), None);
    assert!(a.marker().is_some() && a.home_marker().is_some());
    let away = h.w.dir.path().join("gone.git");
    std::fs::rename(h.w.remote(), &away).unwrap();
    assert_eq!(a.resume(true), None, "닿지 못하면 둔다");
    assert!(a.marker().is_some() && a.home_marker().is_some());
    std::fs::rename(&away, h.w.remote()).unwrap();
    assert_eq!(a.resume(true), None);
    assert!(a.marker().is_none() && a.home_marker().is_none());
    assert_eq!(a.swapped_sides("버림"), [false; 7]);

    // 받은 것은 묻지 않아도 안다. 다른 명령이 도는 동안은 두고 지나간다.
    assert!(a.crash(a.board(), "after-push", || a.swap()));
    let held = crate::fs::try_hold(&record_lock_file(&a.home, true)).unwrap().unwrap();
    assert_eq!(a.resume(false), None);
    drop(held);
    let said = (0..50).find_map(|_| a.resume(false).or_else(|| { std::thread::sleep(Duration::from_millis(100)); None }));
    assert_eq!(said.as_deref(), Some("맞바꿈"));
    assert_eq!(a.swapped_sides("이음"), [true; 7]);
}

/// 원격이 받은 뒤 사람이나 다른 PC 가 커밋해도 이 PC 의 기록은 저장소와 함께 간다.
#[test]
fn hand_commits_after_an_interrupted_swap() {
    for point in ["after-push", "bring:after-one-file", "bring:after-files", "both:board-done"] {
        let h = Homes::swapping(true);
        let a = &h.w.a;
        assert!(a.crash(a.board(), point, || a.swap()), "{point}");
        put(&a.board().join("notes.md"), "hand\n");
        a.git(&["add", "notes.md"]);
        a.git(&["commit", "-q", "-m", "hand", "--only", "--", "notes.md"]);
        h.w.b.done(&mut *new("late"));
        assert_eq!(a.resume(true).as_deref(), Some("맞바꿈"), "{point}");
        a.home_log("next").0.unwrap_or_else(|why| panic!("{point}: {why}"));
        assert_eq!(a.swapped_sides(point), [true; 7], "{point}");
        assert!(a.marker().is_none() && a.home_marker().is_none(), "{point}");
    }
}

/// 원격이 거절하거나 이 PC 의 기록을 읽지 못하면 아무것도 바뀌지 않는다. 다른 PC 가 먼저 올렸으면 받은 뒤 다시 정한다.
#[test]
fn a_refused_swap_changes_nothing() {
    let h = Homes::swapping(true);
    let a = &h.w.a;
    let before = (a.state(), a.home_status(), h.w.remote_head(), h.remote_head());
    hook(&h.w.remote().join("hooks/pre-receive"), "echo 안됨 >&2; exit 1");
    assert!(a.swap().0.unwrap_err().contains("거절했다"));
    std::fs::remove_file(h.w.remote().join("hooks/pre-receive")).unwrap();
    assert_eq!((a.state(), a.home_status(), h.w.remote_head(), h.remote_head()), before);
    assert_eq!(a.swapped_sides("거절"), [false; 7]);
    h.w.b_first("before-push", || new("late"));
    a.swap().0.unwrap();
    assert_eq!(a.swapped_sides("다시"), [true; 7]);
    assert!(a.text("tickets/open/T-0003-late.md").is_some());
}

/// PM 홈에서 바뀌는 문서가 없는 맞바꾸기도 같다. 기록을 읽는 훅이 끝냈으면 다음 쓰는 명령이 한 번 멈추고 알린다.
#[test]
fn a_swap_without_home_documents_is_finished_and_told_once() {
    for point in ["here:listed", "here:after-one-file"] {
        let h = Homes::swapping(true);
        let a = &h.w.a;
        assert!(a.crash(a.root(), point, || a.swap_with(false)), "{point}");
        crate::pool_store::read_records(&a.home).unwrap();
        assert_eq!(a.swapped_sides(point), [true, false, true, true, true, true, true], "{point}");
        let told = a.push(&mut *new("early")).0.unwrap_err();
        assert!(told.contains("맞바꿈"), "{point}: {told}");
        assert!(!files_under(a.board(), "tickets").iter().any(|rel| rel.contains("early")), "{point}");
        a.push(&mut *new("early")).0.unwrap();
        assert!(files_under(a.board(), "tickets").iter().any(|rel| rel.contains("early")), "{point}");
        assert_eq!(a.resume(true), None, "{point}");
    }
}

/// 커밋이 들어 있는지는 한 번에 묻고 번호가 같으면 묻지 않는다. 없는 커밋은 거짓이고, 읽지 못하는 저장소와 `merge-base` 의 실패는 실패다.
#[test]
fn one_commit_inside_another_is_asked_once() {
    let w = World::new();
    let old = w.a.head().trim().to_string();
    w.a.put("notes.md", "n\n");
    w.a.hand_commit();
    let new = w.a.head().trim().to_string();
    let real = RealGit::new(&w.env).unwrap();
    let asked = |root: &Path, newer: &str, older: &str| {
        let git = Intercept::new(&real);
        let found = Git { runner: &git, root }.contains(newer, older).map_err(told);
        let calls = git.calls.borrow().len();
        (found, calls)
    };
    let board = w.a.board();
    assert_eq!(asked(board, &new, &new), (Ok(true), 0));
    assert_eq!(asked(board, "HEAD", &new), (Ok(true), 1));
    assert_eq!(asked(board, &new, &old), (Ok(true), 1));
    assert_eq!(asked(board, &old, &new), (Ok(false), 1));
    let nowhere = "1".repeat(40);
    for (newer, older) in [("refs/heads/none", old.as_str()), (&new, &nowhere), (&nowhere, &new)] {
        assert_eq!(asked(board, newer, older).0, Ok(false), "{newer} {older}");
    }
    // 첫 커밋 앞의 HEAD 도 없는 커밋이다.
    let empty = w.dir.path().join("empty");
    init(&w.env, &empty);
    assert_eq!(asked(&empty, "HEAD", &old).0, Ok(false));

    let outside = w.dir.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    let why = asked(&outside, "HEAD", &old).0.unwrap_err();
    assert!(why.contains("'rev-parse', '-q', '--verify', 'HEAD^{commit}'") && why.contains("status 128"), "{why}");
    let prefix: Vec<&str> = GIT_SETTINGS.iter().copied().chain(["merge-base"]).collect();
    let git = Intercept::new(&real).on(&prefix, |_, _, _| crate::git::scripted::ok(128, "", "fatal: 깨진 객체\n"));
    let why = told(Git { runner: &git, root: board }.contains(&new, &old).unwrap_err());
    assert!(why.contains(&format!("'merge-base', '--is-ancestor', '{old}', '{new}'")) && why.contains("깨진 객체"), "{why}");
}

/// 커밋된 글은 한 번에 읽는다. 그 커밋에 없는 파일과 첫 커밋 앞은 글 없음이고, 있는데 읽지 못하면 실패다.
#[test]
fn committed_text_is_read_in_one_call() {
    let w = World::new();
    let real = RealGit::new(&w.env).unwrap();
    let blob: Vec<&str> = GIT_SETTINGS.iter().copied().chain(["cat-file", "blob"]).collect();
    let name = [GIT_SETTINGS.as_slice(), &["rev-parse", "-q", "--verify"]].concat();
    let read = |git: &Intercept, pc: &Pc, rel: &str| pc.ctx(git, |ctx| committed_text(ctx, Place::Board, &pc.board().join(rel))).0;
    let git = Intercept::new(&real);
    w.a.put(ROUND, "고치는 중\n");
    assert_eq!(read(&git, &w.a, ROUND).unwrap().as_deref(), Some("round\n\nempty\n"));
    assert_eq!((git.count_prefix(&blob), git.count_prefix(&name)), (1, 0));
    assert_eq!(read(&git, &w.a, "none.md").unwrap(), None);
    let fresh = pc_at(w.dir.path(), &w.env, "fresh");
    init(&w.env, fresh.board());
    assert_eq!(read(&git, &fresh, ROUND).unwrap(), None);

    let id = w.a.git(&["rev-parse", &format!("HEAD:{ROUND}")]).trim().to_string();
    let git = Intercept::new(&real).on(&blob, |_, _, _| crate::git::scripted::ok(128, "", "fatal: 깨진 객체\n"));
    let why = read(&git, &w.a, ROUND).unwrap_err();
    assert!(why.contains(&format!("'cat-file', 'blob', '{id}'")) && why.contains("깨진 객체"), "{why}");
}
