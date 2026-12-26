//! 통합 브랜치의 받기, 합친 커밋, 올리기 — 이 PC 와 원격이 만나는 모든 상태(표 6).

use crate::session_rig::{write, SessionRig};
use pm_infra::integration::{Integration, Received};
use pm_infra::record_push::Pushed;
use std::path::{Path, PathBuf};

const REPO: &str = "code";
const BASE: &str = "release/2.0";
const BRANCH: &str = "task/one";

struct Rig {
    rig: SessionRig,
    slot: PathBuf,
    remote: PathBuf,
}

impl Rig {
    fn new(tag: &str) -> Rig {
        let rig = SessionRig::new(tag);
        let (slot, remote) = (rig.slot(), rig.home.root.join("remote.git"));
        rig.git(&slot, &["checkout", "-q", "-B", BASE]);
        rig.git(&rig.home.root, &["clone", "-q", "--bare", slot.to_str().unwrap(), remote.to_str().unwrap()]);
        rig.git(&slot, &["remote", "add", "origin", remote.to_str().unwrap()]);
        rig.git(&slot, &["fetch", "-q", "origin"]);
        rig.git(&slot, &["checkout", "-q", "-B", BRANCH]);
        let rig = Rig { rig, slot, remote };
        rig.commit("mine.txt");
        rig
    }

    fn git(&self, at: &Path, args: &[&str]) -> String {
        self.rig.git(at, args).trim().to_string()
    }

    fn commit(&self, file: &str) -> String {
        write(&self.slot.join(file), file);
        self.git(&self.slot, &["add", "-A"]);
        self.git(&self.slot, &["commit", "-q", "-m", file]);
        self.git(&self.slot, &["rev-parse", "HEAD"])
    }

    /// 이 PC 의 통합 브랜치를 옮기지 않고 그 위의 커밋을 만들어 `to` 에 둔다.
    fn on_base(&self, file: &str, to: &str) -> String {
        self.git(&self.slot, &["checkout", "-q", "--detach", BASE]);
        let made = self.commit(file);
        // 다른 PC 가 올린 것이다. 새 git 은 원격의 주소로 올려도 이 PC 가 받은 기록을 옮기므로 되돌린다.
        let tracking = format!("refs/remotes/origin/{BASE}");
        let received = self.tip(&self.slot, &tracking);
        self.git(&self.slot, &["push", "-q", to, &format!("HEAD:refs/heads/{BASE}")]);
        self.git(&self.slot, &["update-ref", &tracking, &received]);
        self.git(&self.slot, &["checkout", "-q", BRANCH]);
        made
    }

    fn tip(&self, at: &Path, name: &str) -> String {
        self.git(at, &["rev-parse", name])
    }

    fn open<T>(&self, body: impl FnOnce(&Integration) -> T) -> T {
        self.rig.with_ctx(|ctx| body(&Integration::open(ctx, &self.slot, REPO, BASE).unwrap()))
    }

    fn receive(&self) -> Received {
        self.open(|open| open.receive().unwrap())
    }

    /// 묶음을 합친 커밋. 부모는 이 PC 의 통합 브랜치와 묶음 끝이다.
    fn merged(&self) -> String {
        let (base, mine) = (self.tip(&self.slot, BASE), self.tip(&self.slot, BRANCH));
        self.open(|open| open.merged_commit(Some(&base), &mine, "합침").unwrap().unwrap())
    }
}

#[test]
fn receiving_follows_the_remote_and_names_what_is_unsent() {
    let rig = Rig::new("int-receive");
    let start = rig.tip(&rig.slot, BASE);
    assert_eq!(rig.receive(), Received::Ready { tip: Some(start), fresh: 0, unsent: Vec::new() });
    let theirs = rig.on_base("theirs.txt", rig.remote.to_str().unwrap());
    assert_eq!(rig.receive(), Received::Ready { tip: Some(theirs.clone()), fresh: 1, unsent: Vec::new() });
    assert_eq!(rig.tip(&rig.slot, BASE), theirs);

    // 이 PC 에만 있는 커밋.
    let own = rig.on_base("own.txt", ".");
    let Received::Ready { tip, unsent, .. } = rig.receive() else { panic!("올릴 수 있다") };
    assert_eq!((tip.as_deref(), unsent.iter().map(|commit| commit.sha.as_str()).collect::<Vec<_>>()), (Some(own.as_str()), vec![own.as_str()]));

    // 원격도 앞섰다. 아무 쪽도 바꾸지 않는다.
    rig.git(&rig.slot, &["update-ref", &format!("refs/heads/{BASE}"), &theirs]);
    let more = rig.on_base("more.txt", rig.remote.to_str().unwrap());
    rig.git(&rig.slot, &["update-ref", &format!("refs/heads/{BASE}"), &own]);
    let Received::Split(split) = rig.receive() else { panic!("갈라졌다") };
    assert_eq!(split.iter().map(|commit| commit.sha.as_str()).collect::<Vec<_>>(), [own.as_str()]);
    assert_eq!((rig.tip(&rig.slot, BASE), rig.tip(&rig.remote, BASE)), (own, more));
}

/// 원격에 아직 없는 통합 브랜치도 이 PC 에만 있는 커밋이 있을 때만 올릴 것이 있다. 막 만든 브랜치는 부모의 끝을 가리킨다.
#[test]
fn a_new_branch_without_commits_has_nothing_to_send() {
    let rig = Rig::new("int-new-branch");
    let unsent = |branch: &str| rig.rig.with_ctx(|ctx| Integration::open(ctx, &rig.slot, REPO, branch).unwrap().has_unsent().unwrap());
    rig.git(&rig.slot, &["branch", "-q", "task/main", BASE]);
    assert!(!unsent("task/main"));
    assert!(unsent(BRANCH));
}

/// 합친 커밋은 작업 폴더와 브랜치를 바꾸지 않고 묶음 끝의 트리를 갖는다. 올리지 못하고 남은 것은 원격이 앞서면 버린다.
#[test]
fn a_merged_commit_left_here_is_dropped_only_when_the_branch_keeps_it() {
    let rig = Rig::new("int-merge");
    let (base, mine) = (rig.tip(&rig.slot, BASE), rig.tip(&rig.slot, BRANCH));
    let made = rig.merged();
    assert_eq!(rig.git(&rig.slot, &["log", "-1", "--format=%P|%s", &made]), format!("{base} {mine}|합침"));
    assert_eq!(rig.tip(&rig.slot, &format!("{made}^{{tree}}")), rig.tip(&rig.slot, &format!("{mine}^{{tree}}")));
    assert_eq!((rig.tip(&rig.slot, BASE), rig.git(&rig.slot, &["status", "--porcelain"])), (base.clone(), String::new()));

    rig.on_base("theirs.txt", rig.remote.to_str().unwrap());
    let theirs = rig.tip(&rig.remote, BASE);
    rig.open(|open| open.advance(Some(&base), &made).unwrap().unwrap());
    assert!(matches!(rig.receive(), Received::Ready { tip: Some(tip), .. } if tip == theirs));
    assert_eq!(rig.tip(&rig.slot, BASE), theirs);

    // 묶음 브랜치에 남아 있지 않은 커밋을 담았으면 버리지 않는다.
    rig.git(&rig.slot, &["update-ref", &format!("refs/heads/{BASE}"), &made]);
    rig.git(&rig.slot, &["checkout", "-q", "--detach"]);
    rig.git(&rig.slot, &["branch", "-q", "-D", BRANCH]);
    assert!(matches!(rig.receive(), Received::Split(_)));
    assert_eq!(rig.tip(&rig.slot, BASE), made);
}

#[test]
fn sending_tells_behind_refused_and_unreachable_apart() {
    let rig = Rig::new("int-send");
    let made = rig.merged();
    let before = rig.tip(&rig.slot, BASE);
    rig.on_base("theirs.txt", rig.remote.to_str().unwrap());
    assert_eq!(rig.open(|open| open.send(&made).unwrap()), Pushed::Behind);
    rig.git(&rig.remote, &["update-ref", &format!("refs/heads/{BASE}"), &before]);
    rig.git(&rig.remote, &["config", "receive.denyDeletes", "true"]);
    let hook = rig.remote.join("hooks/pre-receive");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    crate::fake_exec::write_executable(&hook, "#!/bin/sh\necho no-entry >&2\nexit 1\n");
    let refused = rig.open(|open| open.send(&made).unwrap());
    assert!(matches!(&refused, Pushed::Refused(why) if why.contains("no-entry")), "{refused:?}");
    std::fs::remove_file(&hook).unwrap();
    let away = rig.remote.with_extension("away");
    std::fs::rename(&rig.remote, &away).unwrap();
    assert!(matches!(rig.open(|open| open.send(&made).unwrap()), Pushed::Unreachable(_)));
    assert!(matches!(rig.receive(), Received::Unreachable(_)));
    std::fs::rename(&away, &rig.remote).unwrap();
    assert_eq!(rig.tip(&rig.slot, BASE), before, "거절된 동안 이 PC 는 그대로다");
    assert_eq!(rig.open(|open| open.send(&made).unwrap()), Pushed::Accepted);
    assert_eq!(rig.open(|open| open.merged(&rig.tip(&rig.slot, BRANCH)).unwrap()), Some(made));
}

/// 사용자가 합친 커밋에 내용을 더했으면 묶음 브랜치가 남아 있어도 버리지 않는다. 아무 쪽도 바꾸지 않는다.
#[test]
fn a_merge_with_its_own_content_is_kept() {
    let rig = Rig::new("int-own");
    let made = rig.merged();
    rig.git(&rig.slot, &["checkout", "-q", "--detach", &made]);
    write(&rig.slot.join("added.txt"), "더한 것");
    rig.git(&rig.slot, &["add", "-A"]);
    rig.git(&rig.slot, &["commit", "-q", "--amend", "--no-edit"]);
    let own = rig.tip(&rig.slot, "HEAD");
    rig.on_base("theirs.txt", rig.remote.to_str().unwrap());
    let theirs = rig.tip(&rig.remote, BASE);
    rig.git(&rig.slot, &["update-ref", &format!("refs/heads/{BASE}"), &own]);
    assert!(matches!(rig.receive(), Received::Split(_)));
    assert_eq!((rig.tip(&rig.slot, BASE), rig.tip(&rig.remote, BASE)), (own, theirs));
}

/// 통합 브랜치를 든 폴더가 없을 때, 앞에서 본 끝과 다르면 옮기지 않는다.
#[test]
fn a_branch_moved_since_it_was_seen_is_left_alone() {
    let rig = Rig::new("int-seen");
    let (seen, made) = (rig.tip(&rig.slot, BASE), rig.merged());
    let other = rig.on_base("other.txt", ".");
    assert!(rig.open(|open| open.advance(Some(&seen), &made).unwrap()).is_err());
    assert_eq!(rig.tip(&rig.slot, BASE), other);
}
