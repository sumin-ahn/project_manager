//! `pm config`·`pm worktree` 프로세스 시험의 홈 만들기 도우미(설계 11.4절). 임시 폴더·환경 정리·git 은 `tests/common` 을 쓴다.
//!
//! - 홈 B: board 폴더(`.project_manager/board/tickets`)가 따로 git 저장소이고 board 원격(임시 bare)이 있다.
//! - 홈 N: 홈 B 와 같되 board 원격이 없다.
//! - 홈 A: board 폴더가 없다(board 는 `.project_manager/wiki`, 등록부는 `.project_manager/areas.md`), board git 이 없다.
//! - 코드 원격: 브랜치 main·develop·feat-x, 파일 `a/x.txt`·`b/y.txt`·`top.txt`.
#![allow(dead_code)]

use crate::common::saved::Stage;
use crate::common::{git, hermetic, Run, Tmp};
use std::path::{Path, PathBuf};

pub const LEASES: &str = ".project_manager/.local/worktree-leases.json";
/// 로컬 경로 submodule 원격을 받게 한다(작업 폴더 안 git 설정에만 둔다).
const GITCONFIG_FILE_PROTOCOL: &str = "[protocol \"file\"]\n\tallow = always\n";
/// 커밋하지 않는 PC 별 파일.
const PER_CLONE_FILES: &str =
    "\n/work/\n/.repos/\n/.project_manager/.local/\n/.project_manager/local.conf\n/.project_manager/wiki/board.md\n";

#[derive(Clone, Copy, PartialEq)]
pub enum Layout {
    B,
    N,
    A,
}

pub struct SlotHome {
    pub tmp: Tmp,
    pub home: PathBuf,
    pub layout: Layout,
}

impl SlotHome {
    pub fn new(tag: &str, layout: Layout) -> SlotHome {
        static STAGES: [Stage<()>; 3] = [const { Stage::new() }; 3];
        let tmp = Tmp::new(tag);
        STAGES[layout as usize].copy(&tmp, || {
            let made = SlotHome::made(tag, layout);
            let root = made.tmp.0.clone();
            (made, root, ())
        });
        let home = tmp.0.join("home");
        SlotHome { tmp, home, layout }
    }

    fn made(tag: &str, layout: Layout) -> SlotHome {
        let tmp = Tmp::new(tag);
        tmp.set_git_email("t@t");
        let mut config = std::fs::read_to_string(tmp.gitconfig()).unwrap();
        config.push_str(GITCONFIG_FILE_PROTOCOL);
        std::fs::write(tmp.gitconfig(), config).unwrap();
        let home = tmp.0.join("home");
        let pm = home.join(".project_manager");
        std::fs::create_dir_all(pm.join(".local")).unwrap();
        std::fs::create_dir_all(pm.join("wiki")).unwrap();
        crate::common::write_engine_pin(&home);
        if layout != Layout::A {
            let board = pm.join("board");
            std::fs::create_dir_all(board.join("tickets")).unwrap();
            std::fs::write(board.join("tickets/.gitkeep"), "").unwrap();
            git(&tmp, &board, &["init", "-q"]);
            git(&tmp, &board, &["symbolic-ref", "HEAD", "refs/heads/main"]);
            git(&tmp, &board, &["add", "-A"]);
            git(&tmp, &board, &["commit", "-q", "-m", "init"]);
            if layout == Layout::B {
                let remote = tmp.0.join("board-remote.git");
                git(&tmp, &tmp.0, &["init", "-q", "--bare", remote.to_str().unwrap()]);
                git(&tmp, &board, &["remote", "add", "origin", remote.to_str().unwrap()]);
                git(&tmp, &board, &["push", "-q", "-u", "origin", "main"]);
            }
        }
        // PM 홈은 자기 git 저장소의 최상위다(원격은 없다). board 폴더는 추적하지 않는다(submodule 로 다는 시험이 있다).
        git(&tmp, &home, &["init", "-q"]);
        git(&tmp, &home, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        let mut exclude = std::fs::OpenOptions::new().create(true).append(true).open(home.join(".git/info/exclude")).unwrap();
        std::io::Write::write_all(&mut exclude, PER_CLONE_FILES.as_bytes()).unwrap();
        git(&tmp, &home, &["add", "-A", "--", ".", ":!.project_manager/board"]);
        git(&tmp, &home, &["commit", "-q", "-m", "home init"]);
        SlotHome { tmp, home, layout }
    }

    pub fn board(&self) -> PathBuf {
        self.home.join(".project_manager/board")
    }

    pub fn areas(&self) -> PathBuf {
        match self.layout {
            Layout::A => self.home.join(".project_manager/areas.md"),
            _ => self.board().join("areas.md"),
        }
    }

    pub fn bare(&self, repo: &str) -> PathBuf {
        self.home.join(".repos").join(format!("{repo}.git"))
    }

    pub fn slot(&self, slot: &str) -> PathBuf {
        self.home.join(slot)
    }

    /// 코드 원격을 만들고 경로를 돌려준다.
    pub fn code_remote(&self, name: &str) -> PathBuf {
        let remote = self.tmp.0.join(name);
        std::fs::create_dir_all(remote.join("a")).unwrap();
        std::fs::create_dir_all(remote.join("b")).unwrap();
        git(&self.tmp, &remote, &["init", "-q"]);
        git(&self.tmp, &remote, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        std::fs::write(remote.join("a/x.txt"), "x\n").unwrap();
        std::fs::write(remote.join("b/y.txt"), "y\n").unwrap();
        std::fs::write(remote.join("top.txt"), "top\n").unwrap();
        git(&self.tmp, &remote, &["add", "-A"]);
        git(&self.tmp, &remote, &["commit", "-q", "-m", "first"]);
        git(&self.tmp, &remote, &["branch", "develop"]);
        git(&self.tmp, &remote, &["branch", "feat-x"]);
        remote
    }

    /// submodule `vendor/sub`(원격 `sub-remote`)을 가진 코드 원격을 만들고 경로를 돌려준다.
    pub fn code_remote_with_submodule(&self, name: &str) -> PathBuf {
        let sub = self.tmp.0.join("sub-remote");
        std::fs::create_dir_all(&sub).unwrap();
        git(&self.tmp, &sub, &["init", "-q"]);
        git(&self.tmp, &sub, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        std::fs::write(sub.join("s.txt"), "s\n").unwrap();
        git(&self.tmp, &sub, &["add", "-A"]);
        git(&self.tmp, &sub, &["commit", "-q", "-m", "sub"]);
        let remote = self.code_remote(name);
        git(&self.tmp, &remote, &["submodule", "add", "-q", sub.to_str().unwrap(), "vendor/sub"]);
        git(&self.tmp, &remote, &["commit", "-q", "-m", "submodule"]);
        remote
    }

    /// `pm --home <홈> <args…>` 를 홈 뿌리에서 돌린다.
    pub fn pm(&self, args: &[&str]) -> Run {
        self.pm_env(args, &[])
    }

    pub fn pm_env(&self, args: &[&str], env: &[(&str, &str)]) -> Run {
        let mut cmd = self.command(args);
        for (key, value) in env {
            cmd.env(key, value);
        }
        let output = cmd.output().unwrap();
        Run {
            code: output.status.code().expect("종료 코드"),
            out: String::from_utf8_lossy(&output.stdout).into_owned(),
            err: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }

    /// 띄우기 전의 `pm --home <홈> <args…>` 명령(표준 입출력을 시험이 정한다).
    pub fn command(&self, args: &[&str]) -> std::process::Command {
        let mut cmd = hermetic(env!("CARGO_BIN_EXE_pm"), &self.tmp);
        cmd.arg("--home").arg(&self.home).args(args).current_dir(&self.home);
        cmd
    }

    /// 성공해야 하는 `pm` 호출.
    pub fn ok(&self, args: &[&str]) -> Run {
        let run = self.pm(args);
        assert_eq!(run.code, 0, "pm {args:?}\n{}{}", run.out, run.err);
        run
    }

    /// 코드 원격을 만들어 `config repo add <repo> --git <원격>` 으로 등록하고 원격 경로를 돌려준다.
    pub fn registered(&self, repo: &str) -> PathBuf {
        let remote = self.code_remote(&format!("{repo}-remote"));
        self.ok(&["config", "repo", "add", repo, "--git", remote.to_str().unwrap()]);
        remote
    }

    /// task 하나(`task new` 는 뒤 티켓이라 대여 기록에 task 행을 바로 둔다).
    pub fn task(&self, name: &str) {
        let env = crate::common::engine_env(&self.tmp);
        let out = crate::common::null_out();
        let home = pm_infra::paths::home_at(&self.home, None, None).unwrap();
        let real = pm_infra::git::RealGit::new(&env).unwrap();
        let ctx = pm_infra::ctx::Ctx { home, cwd: &self.home, env: &env, git: &real, out: &out, clock: &pm_infra::clock::SystemClock };
        pm_infra::task_lifecycle::create_task(&ctx, name, &[]).unwrap();
    }

    pub fn leases(&self) -> String {
        std::fs::read_to_string(self.home.join(LEASES)).unwrap_or_default()
    }

    pub fn git(&self, cwd: &Path, args: &[&str]) -> String {
        git(&self.tmp, cwd, args)
    }

    /// board 저장소의 커밋 수.
    pub fn board_commits(&self) -> usize {
        self.git(&self.board(), &["rev-list", "--count", "HEAD"]).trim().parse().unwrap()
    }
}
