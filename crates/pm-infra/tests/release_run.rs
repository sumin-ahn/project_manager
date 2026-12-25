//! 릴리즈의 git 을 실제 git 과 임시 폴더의 맨 원격으로 (ADR-0117, AT-004). 막힌 뒤에는 슬롯의 파일, index, 브랜치가 그대로여야 한다.

use crate::session_rig::{write, SessionRig, TASK};
use pm_core::release_flow_rules::Stop;
use pm_infra::ctx::Ctx;
use pm_infra::release_run::{
    can_advance, catch_up, copy_at, find_site, land, look, prepare_commit, push_branch, push_tag, release_repo, remote_tag, remove_copy, stops, Seen, Site, Want,
};
use std::path::{Path, PathBuf};

const V: &str = "v1.0.0";

/// 저장소 `code` 의 맨 원격, 공용 저장소, 통합 브랜치를 든 `work/code_1`, 묶음 브랜치를 든 `work/code_2`.
struct Rig {
    rig: SessionRig,
    remote: PathBuf,
}

impl Rig {
    fn new(tag: &str, branch: &str) -> Rig {
        let rig = SessionRig::new(tag);
        let (root, home) = (rig.root.clone(), rig.home.root.clone());
        let (seed, remote, shared) = (root.join("seed"), root.join("origin.git"), home.join(".repos/code.git"));
        write(&home.join(".project_manager/areas.md"), &format!("| repo | prefix | git | verify | owner | base | protected | area_owner | ci | ask | release |\n|---|---|---|---|---|---|---|---|---|---|---|\n| code |  | {} | none |  | {branch} |  |  |  |  |  |\n", remote.display()));
        write(&seed.join("VERSION"), "0\n");
        write(&seed.join("old.txt"), "old\n");
        write(&seed.join("dir/c.txt"), "c\n");
        write(&seed.join(".gitignore"), "build/\n");
        for args in [&["init", "-q"][..], &["symbolic-ref", "HEAD", "refs/heads/main"], &["add", "-A"], &["commit", "-q", "-m", "init"], &["branch", "release/1.0"], &["branch", "task/x"]] {
            rig.git(&seed, args);
        }
        if !["main", "release/1.0"].contains(&branch) {
            rig.git(&seed, &["branch", branch]);
        }
        rig.git(&root, &["clone", "-q", "--bare", &seed.display().to_string(), &remote.display().to_string()]);
        rig.git(&home, &["init", "-q"]);
        rig.git(&home, &["clone", "-q", "--bare", &remote.display().to_string(), &shared.display().to_string()]);
        rig.git(&shared, &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
        rig.git(&shared, &["fetch", "-q", "origin"]);
        std::fs::remove_dir_all(home.join("work")).unwrap();
        for (slot, name) in [("code_1", branch), ("code_2", "task/x")] {
            rig.git(&shared, &["worktree", "add", "-q", &home.join("work").join(slot).display().to_string(), name]);
        }
        Rig { rig, remote }
    }

    fn slot(&self) -> PathBuf {
        self.rig.slot()
    }

    fn git(&self, cwd: &Path, args: &[&str]) -> String {
        self.rig.git(cwd, args).trim().to_string()
    }

    fn ctx<T>(&self, body: impl FnOnce(&Ctx) -> T) -> T {
        self.rig.with_ctx(body)
    }

    fn find(&self, slot: Option<i64>, want: Want<'_>) -> Result<Site, Stop> {
        self.ctx(|ctx| find_site(ctx, Some(TASK), "code", slot, want).unwrap())
    }

    fn site(&self) -> Site {
        self.find(None, Want::Release(V)).unwrap()
    }

    fn look(&self) -> Seen {
        let site = self.site();
        self.ctx(|ctx| look(ctx, &site, V).unwrap().unwrap())
    }

    fn reasons(&self, again: bool) -> Vec<String> {
        let (site, seen) = (self.site(), self.look());
        self.ctx(|ctx| stops(ctx, &site, V, "pm release v1.0.0", &seen, again, false).unwrap()).iter().map(|stop| stop.lines().join("\n")).collect()
    }

    fn head(&self) -> String {
        self.git(&self.slot(), &["rev-parse", "HEAD"])
    }

    fn at_remote(&self, name: &str) -> String {
        self.git(&self.remote, &["rev-parse", name])
    }

    /// 슬롯의 파일, index, 브랜치.
    fn state(&self) -> (String, String, String) {
        let slot = self.slot();
        let files = self.git(&slot, &["ls-files", "-s"]);
        (self.head(), self.git(&slot, &["status", "--porcelain", "--branch", "--untracked-files=all"]), files)
    }

    /// 다른 PC 가 `branch` 에 커밋 하나를 올린다.
    fn elsewhere(&self, branch: &str, file: &str, text: &str, message: &str) -> String {
        let other = self.rig.root.join("other");
        if !other.exists() {
            self.git(&self.rig.root, &["clone", "-q", &self.remote.display().to_string(), &other.display().to_string()]);
        }
        self.git(&other, &["fetch", "-q", "origin"]);
        let there = !self.git(&self.remote, &["for-each-ref", &format!("refs/heads/{branch}")]).is_empty();
        self.git(&other, &["checkout", "-q", "-B", "work", &format!("origin/{}", if there { branch } else { "main" })]);
        write(&other.join(file), text);
        self.git(&other, &["add", "-A"]);
        self.git(&other, &["commit", "-q", "-m", message]);
        self.git(&other, &["push", "-q", "origin", &format!("HEAD:refs/heads/{branch}")]);
        self.git(&other, &["rev-parse", "HEAD"])
    }

    /// 사본을 맞추고 `edit` 으로 고쳐 릴리즈 커밋을 만든다.
    fn prepared(&self, edit: impl FnOnce(&Path)) -> (Site, String, String) {
        let (site, tip) = (self.site(), self.head());
        let commit = self.ctx(|ctx| {
            let copy = copy_at(ctx, &site, &tip).unwrap();
            edit(&copy);
            prepare_commit(ctx, &site, V, &tip, &copy).unwrap()
        });
        (site, tip, commit)
    }

    fn landed(&self) -> (Site, String) {
        let (site, tip, commit) = self.prepared(|copy| write(&copy.join("VERSION"), "1\n"));
        self.ctx(|ctx| land(ctx, &site, &tip, &commit).unwrap().unwrap());
        (site, commit)
    }

    fn commit(&self, file: &str, text: &str, message: &str) -> String {
        write(&self.slot().join(file), text);
        self.git(&self.slot(), &["add", "-A"]);
        self.git(&self.slot(), &["commit", "-q", "-m", message]);
        self.head()
    }
}

/// 통합 브랜치를 든 슬롯만 통합 슬롯이다. 다른 task 의 것은 보지 않고, 여럿이면 고르는 줄이 나온다.
#[test]
fn the_integration_slot_is_found() {
    let rig = Rig::new("rel-site", "release/1.0");
    let site = rig.site();
    assert_eq!((site.slot.as_str(), site.branch.as_str(), site.targets.as_slice()), ("work/code_1", "release/1.0", &["main".to_string()][..]));
    assert!(rig.find(Some(1), Want::Release(V)).is_ok());
    let refused = rig.find(Some(2), Want::Release(V)).unwrap_err();
    assert!(refused.why.contains("work/code_2 은 통합 브랜치를 든 슬롯이 아니다"), "{refused:?}");
    let other = rig.ctx(|ctx| find_site(ctx, Some("other"), "code", None, Want::Release(V)).unwrap()).unwrap_err();
    assert!(other.why.contains("release/1.0") && other.next[0] == "`pm config alloc code --task other`", "{other:?}");
    assert_eq!(rig.ctx(|ctx| find_site(ctx, None, "code", None, Want::Release(V)).unwrap()).unwrap().task, TASK);

    // 둘째 통합 브랜치(묶음 기록의 것)를 든 슬롯이 있으면 고르게 한다. 릴리즈 커밋이 생기면 그 슬롯뿐이다.
    let tickets = pm_infra::ticket_store::clusters_dir(&rig.rig.home);
    write(&tickets.join("C-x.md"), "---\nid: C-x\ntickets:\n- T-0001\nbase_branch: task/x\nbranch: task/y\nstatus: open\n---\n");
    let many = rig.find(None, Want::Release(V)).unwrap_err();
    assert_eq!(many.next, ["`pm release v1.0.0 --repo code --slot 1` (release/1.0)", "`pm release v1.0.0 --repo code --slot 2` (task/x)"]);
    let site = rig.find(Some(1), Want::Release(V)).unwrap();
    let tip = rig.head();
    let commit = rig.ctx(|ctx| prepare_commit(ctx, &site, V, &tip, &copy_at(ctx, &site, &tip).unwrap()).unwrap());
    rig.ctx(|ctx| land(ctx, &site, &tip, &commit).unwrap().unwrap());
    assert_eq!(rig.site().slot, "work/code_1");
    assert!(rig.find(Some(2), Want::Release(V)).unwrap_err().why.contains("릴리즈 커밋은 work/code_1 에 있다"));
}

/// 커밋을 든 슬롯이 없어도 통합 브랜치에 든 커밋은 찾는다. 묶음 브랜치에만 있는 커밋은 찾지 않는다.
#[test]
fn a_commit_is_found_without_a_slot() {
    let rig = Rig::new("rel-commit", "main");
    let head = rig.head();
    assert_eq!(rig.find(None, Want::Commit(&head[..8])).unwrap().slot, "work/code_1");
    let pushed = rig.elsewhere("main", "n.txt", "n\n", "다른 PC");
    let site = rig.find(None, Want::Commit(&pushed)).unwrap();
    assert_eq!((site.slot.as_str(), site.branch.as_str()), ("", "main"));
    assert_eq!(rig.ctx(|ctx| site.commit(ctx, &pushed[..7]).unwrap()), Some(pushed));

    let tree = rig.rig.home.root.join("work/code_2");
    write(&tree.join("w.txt"), "w\n");
    rig.git(&tree, &["add", "-A"]);
    rig.git(&tree, &["commit", "-q", "-m", "묶음"]);
    let work = rig.git(&tree, &["rev-parse", "HEAD"]);
    assert!(rig.find(None, Want::Commit(&work)).unwrap_err().why.contains("통합 브랜치에 든 커밋이 아니다"));
    assert!(rig.find(None, Want::Commit("0123456789")).unwrap_err().why.contains("찾지 못했다"));
}

/// 통합 브랜치가 곧 보호 브랜치면 그 자리에 브랜치 없이 있는 슬롯을 받는다. 딴 자리에 있는 것과 맡긴 일이 있는 것은 아니다. 보호 브랜치가 아닌 통합
/// 브랜치에서는 받지 않는다.
#[test]
fn a_slot_without_a_branch_stands_for_the_protected_branch() {
    let rig = Rig::new("rel-detached", "main");
    rig.git(&rig.slot(), &["checkout", "-q", "--detach"]);
    let (site, commit) = rig.landed();
    assert_eq!((site.slot.as_str(), site.branch.as_str(), site.targets.as_slice()), ("work/code_1", "main", &["main".to_string()][..]));
    assert_eq!(rig.head(), commit);
    assert_ne!(rig.at_remote("main"), commit, "확인 전에는 보호 브랜치를 올리지 않는다");
    assert_eq!(rig.look().release, Some(commit), "올리지 않은 릴리즈 커밋도 그 슬롯에서 찾는다");

    rig.git(&rig.slot(), &["reset", "-q", "--hard", "origin/main"]);
    rig.commit("free.txt", "f\n", "브랜치 없는 커밋");
    assert!(rig.find(None, Want::Release(V)).is_err());
    rig.git(&rig.slot(), &["reset", "-q", "--hard", "origin/main"]);
    assert!(rig.find(None, Want::Release(V)).is_ok());
    rig.rig.change("developer", |row| row.work = vec![crate::session_rig::work("T-0001", "developer", "work/code_1")]);
    assert!(rig.find(None, Want::Release(V)).is_err());

    let rig = Rig::new("rel-detached-plain", "release/1.0");
    rig.git(&rig.slot(), &["checkout", "-q", "--detach"]);
    assert!(rig.find(None, Want::Release(V)).is_err());
}

/// 사본에서 고침, 새 파일, 지움, 실행 비트가 커밋에 그대로 들고 무시한 파일은 들지 않는다. 슬롯은 받아들여진 뒤에만 움직인다. 사본의 `origin` 은 원격이다.
#[test]
fn the_release_commit_holds_what_changed_in_the_copy() {
    let rig = Rig::new("rel-prepare", "release/1.0");
    let before = rig.state();
    let (site, tip, commit) = rig.prepared(|copy| {
        assert_eq!(rig.git(copy, &["remote", "get-url", "origin"]), rig.remote.display().to_string());
        assert_eq!(rig.git(copy, &["status", "--porcelain"]), "");
        write(&copy.join("VERSION"), "1\n");
        write(&copy.join("new/n.txt"), "n\n");
        write(&copy.join("build/out"), "x");
        std::fs::remove_file(copy.join("old.txt")).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(copy.join("dir/c.txt"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    });
    assert_eq!(rig.state(), before);
    let slot = rig.slot();
    let mut changed = vec!["M\tVERSION", "A\tnew/n.txt", "D\told.txt"];
    if cfg!(unix) {
        changed.insert(1, "M\tdir/c.txt");
        assert!(rig.git(&slot, &["ls-tree", &commit, "dir/c.txt"]).starts_with("100755"));
    }
    assert_eq!(rig.git(&slot, &["diff", "--name-status", &tip, &commit]).lines().collect::<Vec<_>>(), changed);
    assert_eq!(rig.git(&slot, &["log", "-1", "--format=%s|%P", &commit]), format!("release: v1.0.0|{tip}"));

    assert!(rig.ctx(|ctx| land(ctx, &site, &tip, &commit).unwrap().unwrap()), "보호 브랜치가 아니면 올린다");
    assert_eq!((rig.head(), rig.at_remote("release/1.0")), (commit.clone(), commit));
    assert_eq!(rig.git(&slot, &["status", "--porcelain"]), "");
    remove_copy(&rig.rig.home, "code").unwrap();
    remove_copy(&rig.rig.home, "code").unwrap();
}

/// 폴더를 좁힌 슬롯에서도 보지 않는 파일이 사라지지 않는다. 바꾼 것이 없어도 릴리즈 커밋은 생기고 내용이 같다.
#[test]
fn a_narrowed_slot_keeps_the_other_folders() {
    let rig = Rig::new("rel-sparse", "release/1.0");
    rig.git(&rig.slot(), &["config", "core.sparseCheckout", "true"]);
    let info = rig.git(&rig.slot(), &["rev-parse", "--git-path", "info/sparse-checkout"]);
    write(&rig.slot().join(info), "/*\n!/dir/\n");
    rig.git(&rig.slot(), &["read-tree", "-mu", "HEAD"]);
    assert!(!rig.slot().join("dir/c.txt").exists());
    let (site, tip, commit) = rig.prepared(|copy| assert!(copy.join("dir/c.txt").is_file()));
    assert_eq!(rig.git(&rig.slot(), &["rev-parse", &format!("{tip}^{{tree}}")]), rig.git(&rig.slot(), &["rev-parse", &format!("{commit}^{{tree}}")]));
    rig.ctx(|ctx| land(ctx, &site, &tip, &commit).unwrap().unwrap());
    assert!(!rig.slot().join("dir/c.txt").exists());
}

/// 원격이 거절하거나 그 사이 슬롯이 바뀌면 아무것도 옮기지 않는다.
#[test]
fn a_refused_landing_leaves_the_slot() {
    let rig = Rig::new("rel-refused", "release/1.0");
    let (site, tip, commit) = rig.prepared(|copy| write(&copy.join("VERSION"), "1\n"));
    let before = rig.state();
    let pushed = rig.elsewhere("release/1.0", "n.txt", "n\n", "앞섬");
    let refused = rig.ctx(|ctx| land(ctx, &site, &tip, &commit).unwrap()).unwrap_err();
    assert!(refused.why.contains("release/1.0 의 push 가 거절됐다"), "{refused:?}");
    assert_eq!((rig.state(), rig.at_remote("release/1.0")), (before, pushed));
    write(&rig.slot().join("VERSION"), "손\n");
    let dirty = rig.ctx(|ctx| land(ctx, &site, &tip, &commit).unwrap()).unwrap_err();
    assert!(dirty.why.contains("이 바뀌었다"), "{dirty:?}");
    assert_eq!(std::fs::read_to_string(rig.slot().join("VERSION")).unwrap(), "손\n");
}

/// 제목이 꼭 같은 커밋만 릴리즈 커밋이다. 원격의 태그가 가리키는 릴리즈 커밋이 먼저다.
#[test]
fn only_the_exact_title_counts() {
    let rig = Rig::new("rel-title", "release/1.0");
    rig.commit("a.txt", "1\n", "release: v1.0.0-rc1");
    rig.commit("a.txt", "2\n", "뒤에 release: v1.0.0");
    assert_eq!(rig.look().release, None);
    let first = rig.commit("a.txt", "3\n", "release: v1.0.0");
    let second = rig.commit("a.txt", "4\n", "release: v1.0.0");
    assert_eq!(rig.look().release, Some(second.clone()));
    let site = rig.site();
    rig.ctx(|ctx| {
        assert_eq!(remote_tag(ctx, &site, V).unwrap().unwrap(), None);
        // 이 PC 에 남은 낡은 태그는 덮어쓴다.
        rig.git(&rig.slot(), &["tag", V, &second]);
        push_tag(ctx, &site, V, &first).unwrap().unwrap();
        push_tag(ctx, &site, V, &first).unwrap().unwrap();
        assert_eq!(remote_tag(ctx, &site, V).unwrap().unwrap(), Some(first.clone()));
        let refused = push_tag(ctx, &site, V, &second).unwrap().unwrap_err();
        assert!(refused.why.contains("push 가 거절됐다"), "{refused:?}");
    });
    assert_eq!(rig.at_remote("v1.0.0^{commit}"), first);
    let seen = rig.look();
    assert_eq!((seen.release, seen.tag), (Some(first.clone()), Some(first)));
}

/// 다른 PC 가 올린 태그의 커밋은 받아 온다. 릴리즈 커밋이 아닌 커밋의 태그는 까닭이다. `--again` 은 태그가 있기만 하면 멈춘다.
#[test]
fn a_foreign_tag_is_read_and_judged() {
    let rig = Rig::new("rel-foreign", "release/1.0");
    let commit = rig.elsewhere("side", "s.txt", "s\n", "딴 커밋");
    let other = rig.rig.root.join("other");
    rig.git(&other, &["push", "-q", "origin", ":refs/heads/side"]);
    rig.git(&other, &["tag", V]);
    rig.git(&other, &["push", "-q", "origin", V]);
    let seen = rig.look();
    assert_eq!((seen.tag, seen.release), (Some(commit), None));
    let found = rig.reasons(false);
    assert!(found.len() == 1 && found[0].contains("릴리즈 커밋이 아닌 커밋") && found[0].contains("pm release run --repo code -- git push origin :refs/tags/v1.0.0"), "{found:?}");
    assert!(rig.reasons(true)[0].contains("태그를 먼저 지운다"));
    let (site, seen) = (rig.site(), rig.look());
    let published = rig.ctx(|ctx| stops(ctx, &site, V, "x", &seen, true, true).unwrap());
    assert!(published[0].why.contains("이미 공개했다") && !published[0].lines().join("").contains("refs/tags"), "{published:?}");
}

/// 원격이 앞서기만 했으면 빨리 감는다. 갈라졌으면 `--again` 만 합친다. 뒤에 들어온 것이 없는 `--again` 은 까닭이다.
#[test]
fn the_slot_catches_up_with_the_remote() {
    let rig = Rig::new("rel-catch", "release/1.0");
    let ahead = rig.elsewhere("release/1.0", "n.txt", "n\n", "앞섬");
    assert_eq!(rig.look().tip, ahead);
    assert!(rig.reasons(false).is_empty());
    let site = rig.site();
    assert_eq!(rig.ctx(|ctx| catch_up(ctx, &site, false).unwrap().unwrap()), ahead);
    assert!(rig.slot().join("n.txt").is_file());
    rig.landed();
    let same = rig.reasons(true);
    assert!(same.len() == 1 && same[0].contains("뒤에 들어온 것이 없다"), "{same:?}");

    rig.commit("mine.txt", "m\n", "여기");
    let theirs = rig.elsewhere("release/1.0", "their.txt", "t\n", "저기");
    let main = rig.elsewhere("main", "hot.txt", "h\n", "보호 브랜치의 고침");
    let found = rig.reasons(false);
    assert!(found.len() == 2 && found[0].contains("원격과 갈라졌다") && found[1].contains("보호 브랜치 main 에 이 릴리즈에 없는 커밋"), "{found:?}");
    assert!(found.iter().all(|text| text.contains("`pm release v1.0.0 --again`")));
    let before = rig.state();
    assert!(rig.ctx(|ctx| catch_up(ctx, &site, false).unwrap()).is_err());
    assert_eq!(rig.state(), before);
    assert!(rig.reasons(true).is_empty());
    let tip = rig.ctx(|ctx| catch_up(ctx, &site, true).unwrap().unwrap());
    for commit in [&theirs, &main] {
        rig.git(&rig.slot(), &["merge-base", "--is-ancestor", commit, &tip]);
    }
    assert!(rig.ctx(|ctx| can_advance(ctx, &site, "main", &tip).unwrap()));
}

/// 합치기가 충돌하면 앞에서 합친 것까지 되돌리고 파일 이름을 보인다.
#[test]
fn a_conflict_restores_the_slot() {
    let rig = Rig::new("rel-conflict", "release/1.0");
    rig.commit("VERSION", "여기\n", "여기");
    rig.elsewhere("release/1.0", "n.txt", "n\n", "저기");
    rig.elsewhere("main", "VERSION", "저기\n", "보호 브랜치");
    let site = rig.site();
    let before = rig.state();
    let stopped = rig.ctx(|ctx| catch_up(ctx, &site, true).unwrap()).unwrap_err();
    assert!(stopped.why.contains("origin/main 을 합치지 못했다. 충돌한 파일: VERSION"), "{stopped:?}");
    assert_eq!(rig.state(), before);
}

/// 변경과 도중에 멈춘 git 작업은 첫 쓰기 앞에서 함께 나온다.
#[test]
fn unfinished_work_stops_the_release() {
    let rig = Rig::new("rel-dirty", "release/1.0");
    write(&rig.slot().join("VERSION"), "손\n");
    let marker = rig.git(&rig.slot(), &["rev-parse", "--git-path", "BISECT_LOG"]);
    write(&rig.slot().join(marker), "");
    let found = rig.reasons(false);
    assert!(found.len() == 2 && found[0].contains("BISECT_LOG") && found[1].contains("커밋하지 않은 변경이 있다: VERSION"), "{found:?}");
}

/// 보호 브랜치는 그 커밋까지만 올라간다. 앞선 보호 브랜치와 닿지 않는 원격은 까닭이 된다.
#[test]
fn the_protected_branch_receives_only_the_release_commit() {
    let rig = Rig::new("rel-push", "release/1.0");
    let (site, commit) = rig.landed();
    rig.commit("later.txt", "l\n", "뒤에 합친 묶음");
    rig.ctx(|ctx| push_branch(ctx, &site, "main", &commit).unwrap().unwrap());
    assert_eq!(rig.at_remote("main"), commit);
    assert!(rig.ctx(|ctx| site.holds(ctx, "main", &commit).unwrap()));
    let ahead = rig.elsewhere("main", "hot.txt", "h\n", "앞섬");
    let refused = rig.ctx(|ctx| push_branch(ctx, &site, "main", &rig.head()).unwrap()).unwrap_err();
    assert!(refused.why.contains("main 의 push 가 거절됐다"), "{refused:?}");
    assert_eq!(rig.at_remote("main"), ahead);

    std::fs::rename(&rig.remote, rig.remote.with_extension("gone")).unwrap();
    assert!(rig.find(None, Want::Release(V)).unwrap_err().why.starts_with("원격을 받지 못했다"));
}

/// 원격에서 지운 보호 브랜치는 올릴 곳이 아니다. 있는 것은 목록의 차례로 하나와 통합 브랜치 자신이다.
#[test]
fn a_deleted_branch_is_not_a_target() {
    for (tag, branch, both, one) in [("rel-gone", "main", &["main"][..], &["main"][..]), ("rel-gone-dev", "develop", &["main", "develop"], &["main", "develop"]), ("rel-gone-rel", "release/1.0", &["main"], &["main"])] {
        let rig = Rig::new(tag, branch);
        rig.elsewhere("develop", "d.txt", "d\n", "develop");
        assert_eq!(rig.site().targets, both, "{branch}");
        rig.git(&rig.rig.root.join("other"), &["push", "-q", "origin", ":refs/heads/develop"]);
        assert_eq!(rig.site().targets, one, "{branch}");
    }
}

/// 저장소를 정하는 줄은 이름을 모두 보인다.
#[test]
fn the_repository_is_named_when_there_are_two() {
    let rig = Rig::new("rel-repos", "main");
    let line = |repo: &str| format!("pm release v1 --repo {repo}");
    let pick = |given| release_repo(&rig.rig.home, given, &line).unwrap();
    assert_eq!(pick(None).unwrap(), "code");
    let areas = rig.rig.home.root.join(".project_manager/areas.md");
    let text = std::fs::read_to_string(&areas).unwrap();
    std::fs::write(&areas, format!("{text}| web |  |  | none |  | main |  |  |  |  |  |\n| docs |  |  | none |  | main |  |  |  |  |  |\n")).unwrap();
    std::fs::create_dir_all(rig.rig.home.root.join(".repos/web.git")).unwrap();
    assert_eq!(pick(None).unwrap_err().next, ["`pm release v1 --repo code`", "`pm release v1 --repo web`"]);
    assert_eq!(pick(Some("web")).unwrap(), "web");
    assert!(pick(Some("docs")).unwrap_err().why.contains("등록하지 않은 저장소다: docs"));
}
