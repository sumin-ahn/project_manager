//! 하다 만 재배치와 합침을 알아보고 되돌리는 것.

use crate::session_rig::{write, SessionRig};
use pm_infra::halted::{call_off, halted, rebase_onto, CalledOff, Rebased};
use pm_infra::worktree_git::SlotGit;
use std::path::PathBuf;

struct Rig {
    rig: SessionRig,
    slot: PathBuf,
}

impl Rig {
    /// `one` 과 `two` 가 같은 파일을 다르게 고쳤고 지금은 `two` 다.
    fn new(tag: &str) -> Rig {
        let rig = SessionRig::new(tag);
        let slot = rig.slot();
        let rig = Rig { rig, slot };
        rig.commit("바탕", "바탕\n");
        rig.git(&["checkout", "-q", "-b", "one"]);
        rig.commit("하나", "하나\n");
        rig.git(&["checkout", "-q", "-b", "two", "HEAD~1"]);
        rig.commit("둘", "둘\n");
        rig
    }

    fn git(&self, args: &[&str]) -> String {
        self.rig.git(&self.slot, args)
    }

    fn commit(&self, message: &str, text: &str) {
        write(&self.slot.join("same.txt"), text);
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
    }

    fn file(&self, name: &str, text: &str) {
        write(&self.slot.join(name), text);
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", name]);
    }

    fn with<T>(&self, body: impl FnOnce(&pm_infra::ctx::Ctx, &SlotGit) -> T) -> T {
        self.rig.with_ctx(|ctx| body(ctx, &SlotGit::new(ctx.git, ctx.env, &self.slot).unwrap()))
    }

    fn view(&self) -> (String, String, String) {
        (self.git(&["rev-parse", "two"]), self.git(&["status", "--porcelain", "--branch"]), std::fs::read_to_string(self.slot.join("same.txt")).unwrap())
    }
}

#[test]
fn a_conflict_is_seen_and_called_off() {
    let rig = Rig::new("halt-rebase");
    // 사용자의 설정이 다른 자리에 멈추게 하지 않는다.
    rig.git(&["config", "rebase.backend", "apply"]);
    rig.git(&["config", "rebase.autoStash", "true"]);
    let (before, stopped) = (rig.view(), rig.git(&["rev-parse", "two"]));
    let Rebased::Halted(found) = rig.with(|ctx, git| rebase_onto(ctx, git, "one", &|| false).unwrap()) else { panic!("충돌해야 한다") };
    assert_eq!((found.merge, found.branch.as_deref(), found.commit.as_deref(), found.unmerged.as_slice()), (false, Some("two"), Some(stopped.trim()), &["same.txt".to_string()][..]));
    assert_eq!(rig.with(|_, git| halted(git).unwrap()), Some(found));
    write(&rig.slot.join("new.txt"), "새것\n");
    assert_eq!(rig.with(|ctx, git| call_off(ctx, git).unwrap()), CalledOff::Done { left: vec!["new.txt".into()] });
    std::fs::remove_file(rig.slot.join("new.txt")).unwrap();
    assert_eq!(rig.view(), before);
    assert_eq!(rig.with(|ctx, git| call_off(ctx, git).unwrap()), CalledOff::Nothing);
}

/// 사용자가 부른 재배치는 git 의 판과 설정에 따라 두 폴더 가운데 하나에 멈춘다. `git am` 이 멈춘 것은 재배치가 아니다.
#[test]
fn a_rebase_in_either_folder_is_seen() {
    // git 2.25 에는 `--apply` 가 없고 그것이 기본이다.
    for (form, args) in [("merge", &["rebase", "--merge", "one"][..]), ("apply", &["-c", "rebase.backend=apply", "rebase", "one"])] {
        let rig = Rig::new(&format!("halt-user-{form}"));
        let before = rig.view();
        assert_ne!(rig.with(|ctx, git| ctx.git.run(&git.cwd, args, &[], None).unwrap().code), 0);
        assert!(rig.slot.join(rig.git(&["rev-parse", "--git-path", &format!("rebase-{form}")]).trim()).is_dir());
        let found = rig.with(|_, git| halted(git).unwrap()).unwrap();
        assert_eq!((found.merge, found.broken(), found.branch.as_deref(), found.commit.as_deref()), (false, false, Some("two"), Some(before.0.trim())), "{form}");
        assert_eq!((found.onto, found.from), (Some(rig.git(&["rev-parse", "one"]).trim().to_string()), Some(before.0.trim().to_string())), "{form}");
        assert_eq!(rig.with(|ctx, git| call_off(ctx, git).unwrap()), CalledOff::Done { left: Vec::new() });
        assert_eq!(rig.view(), before);
    }
    let rig = Rig::new("halt-am");
    let folder = rig.slot.join(rig.git(&["rev-parse", "--git-path", "rebase-apply"]).trim());
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("applying"), "").unwrap();
    assert_eq!(rig.with(|_, git| halted(git).unwrap()), None);
}

/// 끝난 재배치가 남기는 `REBASE_HEAD` 는 하다 만 것이 아니다. 멈춘 커밋이 없으면 강제로 끊긴 것이다.
#[test]
fn ended_and_broken_rebases_are_told_apart() {
    let rig = Rig::new("halt-broken");
    assert!(matches!(rig.with(|ctx, git| rebase_onto(ctx, git, "one", &|| false).unwrap()), Rebased::Halted(_)));
    std::fs::remove_file(rig.slot.join(rig.git(&["rev-parse", "--git-path", "rebase-merge/stopped-sha"]).trim())).unwrap();
    assert!(rig.with(|_, git| halted(git).unwrap()).unwrap().broken());
    let lock = rig.slot.join(rig.git(&["rev-parse", "--git-path", "index.lock"]).trim());
    std::fs::write(&lock, "").unwrap();
    assert!(matches!(rig.with(|ctx, git| call_off(ctx, git).unwrap()), CalledOff::Locked(_)));
    assert!(lock.exists());
    std::fs::remove_file(&lock).unwrap();
    assert!(matches!(rig.with(|ctx, git| call_off(ctx, git).unwrap()), CalledOff::Done { .. }));
    rig.git(&["update-ref", "REBASE_HEAD", "HEAD"]);
    assert_eq!(rig.with(|_, git| halted(git).unwrap()), None);
}

/// 도는 동안 끊겼으면 되돌린다. 사용자가 하다 만 합침도 알아보고 되돌린다.
#[test]
fn an_interrupted_rebase_and_a_merge_are_called_off() {
    let rig = Rig::new("halt-merge");
    let before = rig.view();
    assert_eq!(rig.with(|ctx, git| rebase_onto(ctx, git, "one", &|| true).unwrap()), Rebased::Interrupted);
    assert_eq!(rig.view(), before);
    let merged = rig.with(|ctx, git| ctx.git.run(&git.cwd, &["merge", "-q", "one"], &[], None).unwrap().code);
    assert_eq!(merged, 1);
    let found = rig.with(|_, git| halted(git).unwrap()).unwrap();
    assert_eq!((found.merge, found.broken(), found.branch.as_deref()), (true, false, Some("two")));
    assert_eq!(rig.with(|ctx, git| call_off(ctx, git).unwrap()), CalledOff::Done { left: Vec::new() });
    assert_eq!(rig.view(), before);
}

/// 고침이 든 합친 커밋이 있으면 재배치하지 않고 합친다. git 이 저절로 합친 커밋뿐이면 재배치한다. 한쪽의 변경을 버린 합침도 고침이다.
#[test]
fn only_merges_with_own_content_keep_a_branch_from_rebasing() {
    for (tag, own) in [("halt-plain", None), ("halt-added", Some("added")), ("halt-dropped", Some("dropped"))] {
        let rig = Rig::new(tag);
        rig.git(&["checkout", "-q", "-B", "side", "one~1"]);
        rig.file("side.txt", "곁");
        rig.git(&["checkout", "-q", "two"]);
        rig.git(&["merge", "-q", "--no-ff", "--no-commit", "side"]);
        match own {
            Some("added") => write(&rig.slot.join("more.txt"), "더한 것"),
            Some(_) => std::fs::remove_file(rig.slot.join("side.txt")).unwrap(),
            None => {}
        }
        rig.git(&["add", "-A"]);
        rig.git(&["commit", "-q", "-m", "합침"]);
        rig.git(&["checkout", "-q", "side"]);
        rig.file("next.txt", "다음");
        rig.git(&["checkout", "-q", "two"]);
        let before = rig.git(&["rev-parse", "two"]);
        assert_eq!(rig.with(|ctx, git| rebase_onto(ctx, git, "side", &|| false).unwrap()), Rebased::Done);
        let merges = rig.git(&["rev-list", "--merges", "side..two"]).lines().count();
        assert_eq!(merges, if own.is_some() { 2 } else { 0 }, "{tag}");
        assert_eq!((rig.slot.join("more.txt").exists(), rig.slot.join("side.txt").exists(), rig.slot.join("next.txt").exists()), (own == Some("added"), own != Some("dropped"), true), "{tag}");
        if own.is_some() {
            assert_eq!(rig.git(&["rev-parse", "two^1"]), before);
        }
    }
}
