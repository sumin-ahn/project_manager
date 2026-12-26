//! 세션 시험의 임시 PM 홈 — 저장소 `code` 의 슬롯 둘(`work/code_1`, `work/code_2`)과 task `main` 의 세션 넷.
//!
//! 등록 번호는 1 `pm`, 2 `developer`, 3 `developer-order`, 4 `code-reviewer` 이고 하네스 번호는 `s-<이름>` 이다.
#![allow(dead_code)]

use pm_core::home::Home;
use pm_core::worktree_records::{OpenedBy, SessionRow, Work};
use pm_infra::clock::SystemClock;
use pm_infra::ctx::Ctx;
use pm_infra::env::Env;
use pm_infra::git::{GitRunner, RealGit};
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::paths::home_at;
use pm_infra::pool_store::{edit_records, read_records, Records};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);
pub const TASK: &str = "main";
pub const NAMES: [&str; 4] = ["pm", "developer", "developer-order", "code-reviewer"];

pub struct SessionRig {
    pub root: PathBuf,
    pub env: Env,
    pub home: Home,
}

impl Drop for SessionRig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

pub fn null_out() -> Out {
    let sink = || Sink { writer: Box::new(std::io::sink()), terminal: false, encoding: Encoding::Utf8 };
    Out::new(sink(), sink())
}

pub fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// 티켓 `id` 를 슬롯 `slot` 에서 하는 일.
pub fn work(id: &str, role: &str, slot: &str) -> Work {
    Work {
        message: 1,
        ticket: Some(id.into()),
        cluster: None,
        doc: None,
        role: role.into(),
        module: None,
        covers: Vec::new(),
        slot: Some(slot.into()),
        round: Some(format!("{id}/01-{role}.md")),
        approved: None,
        commits: Vec::new(),
        since: "t".into(),
        notice: None,
        extra: Vec::new(),
    }
}

impl SessionRig {
    pub fn new(tag: &str) -> SessionRig {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("session-{tag}-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let root = PathBuf::from(root.canonicalize().unwrap().to_string_lossy().trim_start_matches(r"\\?\"));
        write(&root.join("git-home/.gitconfig"), "[user]\n\tname = t\n\temail = t@example.invalid\n[core]\n\tautocrlf = false\n[maintenance]\n\tauto = false\n");
        let cleared = |name: &str| ["GIT_", "PM_", "CLAUDE", "CODEX", "OPENCODE"].iter().any(|prefix| name.to_ascii_uppercase().starts_with(prefix));
        let mut pairs: Vec<(OsString, OsString)> =
            std::env::vars_os().filter(|(name, _)| !cleared(&name.to_string_lossy()) && name != "HOME" && name != "XDG_CONFIG_HOME").collect();
        pairs.push(("HOME".into(), root.join("git-home").into_os_string()));
        pairs.push(("GIT_CONFIG_NOSYSTEM".into(), "1".into()));
        pairs.push(("GIT_CEILING_DIRECTORIES".into(), root.clone().into_os_string()));
        let folder = root.join("H");
        write(&folder.join(".project_manager/install.json"), "{}\n");
        write(&folder.join(".project_manager/areas.md"), "| repo | prefix | git | verify | owner | base | protected | area_owner | ci | ask | release |\n|---|---|---|---|---|---|---|---|---|---|---|\n| code |  |  | command: git --version |  |  |  |  |\n");
        std::fs::create_dir_all(folder.join(".project_manager/.local")).unwrap();
        let rig = SessionRig { env: Env::from_pairs(pairs), home: home_at(&folder, None, None).unwrap(), root };
        for slot in ["code_1", "code_2"] {
            let tree = folder.join("work").join(slot);
            write(&tree.join("a.txt"), "a\n");
            write(&tree.join("b.txt"), "b\n");
            write(&tree.join("dir/c.txt"), "c\n");
            for args in [&["init", "-q"][..], &["symbolic-ref", "HEAD", "refs/heads/task/x"], &["add", "-A"], &["commit", "-q", "-m", "init"]] {
                rig.git(&tree, args);
            }
        }
        let lease = |slot: &str| format!(r#"{{"slot": "work/{slot}", "repo": "code", "session": "{TASK}", "started": "t", "state": "leased"}}"#);
        write(
            &rig.leases_path(),
            &format!(r#"{{"leases": [{}, {}], "tasks": [{{"name": "{TASK}", "prefix": null, "started": "t"}}]}}"#, lease("code_1"), lease("code_2")),
        );
        edit_records(&rig.home, |records| {
            for name in NAMES {
                let opened_by = if name == "pm" { OpenedBy::User } else { OpenedBy::Pm };
                let mut row = SessionRow { session: format!("s-{name}"), ..SessionRow::new(TASK, name, "claude", opened_by, "t".into()) };
                if opened_by == OpenedBy::Pm {
                    row.set_title(&pm_infra::session_harness::session_title(TASK, name));
                }
                records.add_session(row);
            }
            Ok(())
        })
        .unwrap();
        rig
    }

    pub fn leases_path(&self) -> PathBuf {
        self.home.local_dir.join("worktree-leases.json")
    }

    pub fn slot(&self) -> PathBuf {
        self.home.root.join("work/code_1")
    }

    pub fn git(&self, cwd: &Path, args: &[&str]) -> String {
        let output = RealGit::new(&self.env).unwrap().run(cwd, args, &[], None).unwrap();
        assert_eq!(output.code, 0, "git {args:?}: {}", output.stderr);
        output.stdout
    }

    pub fn with_ctx<T>(&self, body: impl FnOnce(&Ctx) -> T) -> T {
        self.with_env(&self.env, body)
    }

    pub fn with_env<T>(&self, env: &Env, body: impl FnOnce(&Ctx) -> T) -> T {
        let (git, out) = (RealGit::new(env).unwrap(), null_out());
        body(&Ctx { home: self.home.clone(), cwd: &self.home.root, env, git: &git, out: &out, clock: &SystemClock })
    }

    pub fn records(&self) -> Records {
        read_records(&self.home).unwrap()
    }

    pub fn row(&self, name: &str) -> SessionRow {
        self.records().named(TASK, name).unwrap().clone()
    }

    pub fn change(&self, name: &str, change: impl FnOnce(&mut SessionRow)) {
        edit_records(&self.home, |records| {
            change(records.named_mut(TASK, name).unwrap());
            Ok(())
        })
        .unwrap();
    }

    /// 슬롯 `work/code_1` 의 표시.
    pub fn editing(&self) -> Vec<(String, u64)> {
        self.records().leases[0].editing.clone()
    }
}
