//! 완료 기록 시험의 틀 — 임시 PM 홈(임베디드·분리·빈 기준선)을 만들고 `FinishRecord` 를 같은 프로세스에서 부른다.
//!
//! - git 은 작업 폴더 안 설정만 읽는다(`common::engine_env`). 시험이 저장소를 꾸미는 git 은 `common::git`(훅 없음)이다.
//! - 시계는 2026-12-10T00:00:00Z, 현지 오프셋 0 이다.
//! - `Probe` 는 실제 git 을 감싸 호출을 기록하고, 정한 호출에만 합성 실패(종료 코드)를 답한다(제품 코드에 주입 자리를 두지 않는다).
//! - `state` 는 홈 아래 모든 파일(각 `.git` 은 빼고)의 바이트와 저장소마다의 상태·index·HEAD 를 모은다. 선검사가 막은 뒤 이 값이
//!   실행 전과 같아야 한다.
#![allow(dead_code)]

use crate::common::{engine_env, git, Home, Tmp};
use pm_core::exit::{EngineError, Exit};
use pm_cli::finish_record::{CodeTree, FinishError, FinishRecord};
use pm_infra::clock::{Clock, UtcInstant};
use pm_infra::ctx::Ctx;
use pm_infra::env::Env;
use pm_infra::git::{GitError, GitOutput, GitRunner, RealGit};
use pm_infra::out::{Encoding, Out, Sink};
use std::cell::{Cell, RefCell};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

pub const TASK: &str = "t1";
pub const CLUSTER: &str = "C-gen";
/// 2026-12-10T00:00:00Z.
pub const NOW_SECS: i64 = 1_796_860_800;
pub const TODAY: &str = "2026-12-10";
pub const SLOT: &str = "work/code_1";
/// 분리 구성의 통합 브랜치와 묶음 브랜치.
pub const INTEGRATION: &str = "t1";
pub const CLUSTER_BRANCH: &str = "task/gen";
pub const LOG_REL: &str = ".project_manager/wiki/log/current.md";
const HOME_IGNORE: &str = ".project_manager/.local/\n.project_manager/wiki/board.md\n.project_manager/local.conf\n.project_manager/board/\nwork/\n";

/// 틀의 임시 뿌리 — 시스템 임시 폴더 아래. 코드 트리 확인(`slot_worktree_at`)은 위 폴더로 올라가며 `work/` 꼴의 위 홈 대여 기록을
/// 읽으므로, 슬롯 아래(`target/`)에 두면 실제 PM 홈의 대여 기록을 읽는다. 시스템 임시 폴더 위에는 그 꼴이 없다.
pub fn fixture_tmp() -> Tmp {
    Tmp::new_in(&std::env::temp_dir(), "finrec")
}

/// 고정 순간과 오프셋 0 의 시계.
pub struct Fixed;

impl Clock for Fixed {
    fn now(&self) -> UtcInstant {
        UtcInstant { secs: NOW_SECS, micros: 0 }
    }
    fn local_offset(&self, _at: UtcInstant) -> Result<i32, EngineError> {
        Ok(0)
    }
}

/// 받아 두는 출력.
#[derive(Clone, Default)]
pub struct Captured(Rc<RefCell<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Captured {
    pub fn sink(&self) -> Sink {
        Sink { writer: Box::new(self.clone()), terminal: false, encoding: Encoding::Utf8 }
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.borrow()).into_owned()
    }
}

/// 합성 실패 규칙 — 인자 앞부분이 같고(`contains` 가 있으면 그 인자도 들고) 작업 폴더가 `cwd` 아래면(있으면) 그 종료 코드로 답한다.
/// `after_add` 면 `git add` 가 한 번 돈 뒤의 호출만 맞춘다.
pub struct Rule {
    pub prefix: Vec<String>,
    pub contains: Option<String>,
    pub cwd: Option<PathBuf>,
    pub code: i32,
    pub after_add: bool,
}

impl Rule {
    pub fn new(prefix: &[&str], code: i32) -> Rule {
        Rule { prefix: prefix.iter().map(|arg| arg.to_string()).collect(), contains: None, cwd: None, code, after_add: false }
    }
    pub fn containing(mut self, arg: &str) -> Rule {
        self.contains = Some(arg.to_string());
        self
    }
    pub fn at(mut self, cwd: &Path) -> Rule {
        self.cwd = Some(cwd.to_path_buf());
        self
    }
    pub fn after_add(mut self) -> Rule {
        self.after_add = true;
        self
    }
}

/// 실제 git 을 감싸 호출을 기록하고 규칙에 맞는 호출에 합성 실패를 답한다.
pub struct Probe<'a> {
    inner: RealGit<'a>,
    pub calls: RefCell<Vec<(PathBuf, Vec<String>)>>,
    rules: Vec<Rule>,
    added: Cell<bool>,
}

impl<'a> Probe<'a> {
    pub fn new(env: &'a Env, rules: Vec<Rule>) -> Probe<'a> {
        Probe { inner: RealGit::new(env).unwrap(), calls: RefCell::new(Vec::new()), rules, added: Cell::new(false) }
    }

    /// 작업 폴더가 `folder` 이거나 그 아래인 호출 수.
    pub fn calls_under(&self, folder: &Path) -> usize {
        self.calls.borrow().iter().filter(|(cwd, _)| cwd.starts_with(folder)).count()
    }

    pub fn calls_named(&self, subcommand: &str) -> usize {
        self.calls.borrow().iter().filter(|(_, args)| args.first().map(String::as_str) == Some(subcommand)).count()
    }
}

impl GitRunner for Probe<'_> {
    fn run(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>) -> Result<GitOutput, GitError> {
        self.calls.borrow_mut().push((cwd.to_path_buf(), args.iter().map(|arg| arg.to_string()).collect()));
        let matched = self.rules.iter().find(|rule| {
            rule.prefix.len() <= args.len()
                && rule.prefix.iter().zip(args).all(|(want, got)| want == got)
                && rule.contains.as_ref().is_none_or(|needle| args.contains(&needle.as_str()))
                && rule.cwd.as_ref().is_none_or(|folder| cwd.starts_with(folder))
                && (!rule.after_add || self.added.get())
        });
        if let Some(rule) = matched {
            return Ok(GitOutput { code: rule.code, stdout: String::new(), stderr: "fatal: 합성 관측 실패\n".into() });
        }
        let output = self.inner.run(cwd, args, env_add, timeout);
        if args.first() == Some(&"add") {
            self.added.set(true);
        }
        output
    }
}

/// 한 번의 완료 기록 결과.
pub struct Outcome {
    pub result: Result<Exit, FinishError>,
    pub out: String,
    pub err: String,
}

impl Outcome {
    pub fn exit(&self) -> Exit {
        match &self.result {
            Ok(exit) => *exit,
            Err(error) => panic!("완료 기록이 실패로 끝났다: {error:?}\n--- out\n{}\n--- err\n{}", self.out, self.err),
        }
    }

    pub fn observation(&self) -> String {
        match &self.result {
            Err(FinishError::Observation(failure)) => failure.0.clone(),
            other => panic!("관측 실패여야 한다: {other:?}\n{}\n{}", self.out, self.err),
        }
    }

    pub fn engine(&self) -> &EngineError {
        match &self.result {
            Err(FinishError::Pm(pm_core::exit::PmError::Engine(error))) => error,
            other => panic!("엔진 오류여야 한다: {other:?}\n{}\n{}", self.out, self.err),
        }
    }
}

/// 임시 PM 홈과 코드 트리.
pub struct Fx {
    pub home: Home,
    pub code: PathBuf,
    pub env: Env,
    pub board_git: bool,
}

impl Fx {
    /// 임베디드 구성 — PM 홈이 코드 트리다(board 미분리, 티켓은 `wiki/tickets`). 홈은 `main` 에 커밋 하나, 묶음 기록의 통합 브랜치는
    /// `main`. 파일: `src/a.py`, wiki 의 log·roadmap·decisions·raw/spikes·status·architecture.
    pub fn embedded() -> Fx {
        let home = Home::inline_in(fixture_tmp(), Some("t"));
        let root = home.root.clone();
        let wiki = root.join(".project_manager").join("wiki");
        for (rel, text) in [
            ("log/current.md", "# 로그\n"),
            ("decisions/0001-x.md", "# ADR\n"),
            ("raw/spikes/README.md", "# spikes\n"),
            ("architecture.md", "# arch\n"),
            ("status.md", "# status\n"),
            ("roadmap.md", "# roadmap\n"),
        ] {
            write(&wiki.join(rel), text);
        }
        write(&root.join("src").join("a.py"), "x = 1\n");
        write(&root.join(".gitignore"), HOME_IGNORE);
        let fx = Fx { env: engine_env(&home.tmp), code: root.clone(), home, board_git: false };
        fx.home.write_leases(&format!("{{\"leases\": [], \"tasks\": [{{\"name\": \"{TASK}\"}}]}}"));
        fx.cluster(&["T-0001"], "closing", Some("main"), CLUSTER_BRANCH);
        fx.ticket("T-0001", "claimed", "[src/a.py]", "", true);
        fx.git(&root, &["init", "-q"]);
        fx.git(&root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        fx.commit_all(&root, "seed");
        fx
    }

    /// 임베디드 + board git 구성 — 홈 저장소가 board 저장소를 gitlink 로 기록한다(Python `test_finish_skips_submodule_ticket_paths_in_split_layout`).
    pub fn embedded_board() -> Fx {
        let home = Home::board_git_in(fixture_tmp(), Some("t"), true);
        let root = home.root.clone();
        write(&root.join(".project_manager").join("wiki").join("log").join("current.md"), "# 로그\n");
        write(&root.join("src").join("a.py"), "x = 1\n");
        write(&root.join(".gitignore"), &HOME_IGNORE.replace(".project_manager/board/\n", ""));
        let fx = Fx { env: engine_env(&home.tmp), code: root.clone(), home, board_git: true };
        fx.home.write_leases(&format!("{{\"leases\": [], \"tasks\": [{{\"name\": \"{TASK}\"}}]}}"));
        fx.cluster(&["T-0001"], "closing", Some("main"), CLUSTER_BRANCH);
        fx.ticket("T-0001", "claimed", "[src/a.py]", "", true);
        fx.commit_board("tickets");
        fx.git(&root, &["init", "-q"]);
        fx.git(&root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        fx.commit_all(&root, "seed with board gitlink");
        fx
    }

    /// 빈 기준선 구성 — 임베디드와 같되 홈 저장소에 커밋이 없다(HEAD 는 `main`).
    pub fn unborn() -> Fx {
        let fx = Fx::embedded();
        std::fs::remove_dir_all(fx.home.root.join(".git")).unwrap();
        fx.git(&fx.home.root, &["init", "-q"]);
        fx.git(&fx.home.root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        fx
    }

    /// 분리 구성 — board git(`.project_manager/board`, 홈 저장소에서는 무시), PM 홈 저장소(log), 대여 슬롯 `work/code_1`(브랜치
    /// `t1` 에 `README.md`·`x.py`, HEAD 는 `task/gen` 이고 `x.py` 를 고친 커밋 하나). 묶음 `C-gen` 은 T-0002(touches `x.py`)와
    /// T-0004(touches `y.py`), status closing, 통합 브랜치 `t1`.
    pub fn separated() -> Fx {
        let home = Home::board_git_in(fixture_tmp(), Some("t"), true);
        let root = home.root.clone();
        write(&root.join(".project_manager").join("wiki").join("log").join("current.md"), "# 로그\n");
        write(&root.join(".gitignore"), HOME_IGNORE);
        let fx = Fx { env: engine_env(&home.tmp), code: root.join("work").join("code_1"), home, board_git: true };
        fx.git(&root, &["init", "-q"]);
        fx.git(&root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        fx.commit_all(&root, "home seed");
        let slot = fx.code.clone();
        std::fs::create_dir_all(&slot).unwrap();
        fx.git(&slot, &["init", "-q"]);
        fx.git(&slot, &["symbolic-ref", "HEAD", &format!("refs/heads/{INTEGRATION}")]);
        write(&slot.join("README.md"), "fixture\n");
        write(&slot.join("x.py"), "x = 1\n");
        fx.commit_all(&slot, "slot seed");
        fx.git(&slot, &["checkout", "-q", "-b", CLUSTER_BRANCH]);
        write(&slot.join("x.py"), "x = 2\n");
        fx.commit_all(&slot, "x change");
        fx.home.add_lease(SLOT, "code", TASK, Some("leased"), Some("work"));
        fx.cluster(&["T-0002", "T-0004"], "closing", Some(INTEGRATION), CLUSTER_BRANCH);
        fx.ticket("T-0002", "claimed", "[x.py]", "", true);
        fx.ticket("T-0004", "claimed", "[y.py]", "", true);
        fx.commit_board("tickets");
        fx
    }

    pub fn root(&self) -> &Path {
        &self.home.root
    }

    pub fn git(&self, cwd: &Path, args: &[&str]) -> String {
        git(&self.home.tmp, cwd, args)
    }

    pub fn commit_all(&self, cwd: &Path, message: &str) {
        self.git(cwd, &["add", "-A"]);
        self.git(cwd, &["commit", "-qm", message]);
    }

    /// board git 이면 board 저장소의 바뀐 것을 커밋한다.
    pub fn commit_board(&self, message: &str) {
        if self.board_git && !self.git(&self.home.board_root, &["status", "--porcelain"]).is_empty() {
            self.commit_all(&self.home.board_root.clone(), message);
        }
    }

    /// 티켓 `<상태>/<id>-x.md` 를 쓴다(묶음 `C-gen`, 소유 `t/t1`). `touches` 는 YAML 값 글, `extra` 는 머리말에 더할 줄들.
    pub fn ticket(&self, id: &str, status: &str, touches: &str, extra: &str, dod_closed: bool) -> PathBuf {
        let mark = if dod_closed { "x" } else { " " };
        let text = format!(
            "---\nid: {id}\ntitle: 완료 기록 {id}\nstatus: {status}\ncreated: '2026-12-01'\ncreated_by: t/{TASK}\nclaimed_by: t/{TASK}\nclaimed_at: '2026-12-01T00:00:00+00:00'\ncompleted_at: null\ntouches: {touches}\ncluster: {CLUSTER}\ndesign: done\ntags: []\n{extra}---\n\n# {id} — 완료 기록 픽스처\n\n## 설계\n- **경계 실측**: 픽스처\n- **불변식**: 픽스처\n- **표면 상한**: 픽스처\n- **테스트 전략**: 픽스처\n\n## 완료 조건 (Definition of Done)\n- [{mark}] 구현\n"
        );
        for other in ["open", "claimed", "done"] {
            let stale = self.home.tickets().join(other).join(format!("{id}-x.md"));
            if other != status && stale.exists() {
                std::fs::remove_file(stale).unwrap();
            }
        }
        let path = self.home.tickets().join(status).join(format!("{id}-x.md"));
        write(&path, &text);
        path
    }

    /// 묶음 기록 `tickets/clusters/C-gen.md`.
    pub fn cluster(&self, members: &[&str], status: &str, base: Option<&str>, branch: &str) {
        let mut text = format!("---\nid: {CLUSTER}\ntickets:\n");
        for member in members {
            text.push_str(&format!("- {member}\n"));
        }
        text.push_str(&format!("status: {status}\nbranch: '{branch}'\n"));
        if let Some(base) = base {
            text.push_str(&format!("base_branch: {base}\n"));
        }
        text.push_str("---\n");
        write(&self.home.tickets().join("clusters").join(format!("{CLUSTER}.md")), &text);
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(self.root().join(LOG_REL)).unwrap()
    }

    /// 저장소의 index(staged) 경로 — `--no-renames`, `-z`.
    pub fn staged(&self, repo: &Path) -> Vec<String> {
        let out = self.git(repo, &["diff", "--cached", "--name-only", "--no-renames", "-z"]);
        let mut paths: Vec<String> = out.split('\0').filter(|path| !path.is_empty()).map(str::to_string).collect();
        paths.sort();
        paths
    }

    /// `git status --porcelain` 줄(사람이 읽는 꼴).
    pub fn status(&self, repo: &Path) -> String {
        self.git(repo, &["status", "--porcelain", "--untracked-files=all"])
    }

    /// 홈 아래 모든 파일(각 `.git` 과 그 아래는 뺀다)의 바이트와 저장소마다의 상태·index·HEAD·브랜치.
    pub fn state(&self) -> Vec<(String, Vec<u8>)> {
        let mut found = Vec::new();
        collect(self.root(), self.root(), &mut found);
        let mut repos = vec![self.root().to_path_buf()];
        if self.code != self.root() {
            repos.push(self.code.clone());
        }
        if self.board_git {
            repos.push(self.home.board_root.clone());
        }
        for repo in repos {
            for args in [
                vec!["status", "--porcelain", "-z", "--untracked-files=all"],
                vec!["diff", "--cached", "--name-status", "-z"],
                vec!["branch", "--list", "-v", "--no-abbrev"],
            ] {
                found.push((format!("{} {}", repo.display(), args.join(" ")), self.git(&repo, &args).into_bytes()));
            }
        }
        found
    }

    /// 같은 홈에서 `FinishRecord` 를 만들어 `body` 를 부른다(표준 출력·오류를 받아 둔다).
    pub fn with_record<T>(&self, git: &dyn GitRunner, interrupted: &dyn Fn() -> bool, body: impl FnOnce(&FinishRecord) -> T) -> (T, String, String) {
        let (stdout, stderr) = (Captured::default(), Captured::default());
        let out = Out::new(stdout.sink(), stderr.sink());
        let clock = Fixed;
        let ctx = Ctx { home: self.home.engine_home(), cwd: self.root(), env: &self.env, git, out: &out, clock: &clock };
        let record = FinishRecord::new(&ctx, CodeTree::checked(self.code.clone()).unwrap(), TASK, CLUSTER, interrupted);
        let value = body(&record);
        out.finish().unwrap();
        (value, stdout.text(), stderr.text())
    }

    /// 실제 git 으로 `run(ticket, dry_run)`.
    pub fn run(&self, ticket: &str, dry_run: bool) -> Outcome {
        let git = RealGit::new(&self.env).unwrap();
        self.run_with(&git, ticket, dry_run, &|| false)
    }

    pub fn run_with(&self, git: &dyn GitRunner, ticket: &str, dry_run: bool, interrupted: &dyn Fn() -> bool) -> Outcome {
        let (result, out, err) = self.with_record(git, interrupted, |record| record.run(ticket, dry_run));
        Outcome { result, out, err }
    }

    /// 실제 git 으로 `preflight_blocks(ticket)`.
    pub fn preflight(&self, ticket: &str) -> (Result<Vec<String>, FinishError>, String) {
        let git = RealGit::new(&self.env).unwrap();
        let (result, _out, err) = self.with_record(&git, &|| false, |record| record.preflight_blocks(ticket));
        (result, err)
    }
}

pub fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn collect(root: &Path, dir: &Path, found: &mut Vec<(String, Vec<u8>)>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().path()).collect();
    entries.sort();
    for path in entries {
        if path.file_name().is_some_and(|name| name == ".git") {
            continue;
        }
        let rel = path.strip_prefix(root).unwrap().to_string_lossy().into_owned();
        let metadata = std::fs::symlink_metadata(&path).unwrap();
        if metadata.is_dir() {
            found.push((format!("{rel}/"), Vec::new()));
            collect(root, &path, found);
        } else {
            found.push((rel, std::fs::read(&path).unwrap_or_default()));
        }
    }
}
