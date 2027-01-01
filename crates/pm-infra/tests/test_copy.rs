//! 시험할 내용과 그 내용만 꺼낸 사본(AT-012).

use crate::session_rig::{write, SessionRig};
use pm_infra::session_commit::{commit_content, content_of, inner_branch_problem, slot_changes, CommitOutcome, Content};
use pm_infra::test_copy::{copy_path, prepare, remove};
use std::path::{Path, PathBuf};

const SLOT: &str = "work/code_1";
const BRANCH: &str = "task/x";

fn owned(files: &[&str]) -> Vec<String> {
    files.iter().map(|file| file.to_string()).collect()
}

fn content(rig: &SessionRig, files: &[&str]) -> Content {
    rig.with_ctx(|ctx| content_of(ctx, SLOT, &rig.slot(), &owned(files)).unwrap())
}

fn laid(rig: &SessionRig, content: &Content) -> PathBuf {
    rig.with_ctx(|ctx| prepare(ctx, SLOT, &rig.slot(), content).unwrap())
}

fn commit(rig: &SessionRig, files: &[&str], tested: &Content) -> CommitOutcome {
    commit_now(rig, files, tested, None)
}

/// `now` 는 시험이 끝난 뒤에 만들어 둔 내용이다.
fn commit_now(rig: &SessionRig, files: &[&str], tested: &Content, now: Option<Content>) -> CommitOutcome {
    rig.with_ctx(|ctx| commit_content(ctx, SLOT, &rig.slot(), BRANCH, &owned(files), tested, now, "T-0001 일").unwrap())
}

/// 슬롯의 파일 상태, index, 브랜치와 HEAD.
fn slot_state(rig: &SessionRig) -> [String; 4] {
    let tree = rig.slot();
    [&["status", "--porcelain", "--untracked-files=all"][..], &["ls-files", "--stage"], &["for-each-ref"], &["log", "--format=%H", "-1"]].map(|args| rig.git(&tree, args))
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

/// 사본에는 커밋할 내용만 있고, 그 내용이 그대로 커밋된다. 사본을 만들고 지워도 슬롯은 그대로다.
#[test]
fn the_copy_holds_only_what_will_be_committed() {
    let rig = SessionRig::new("copy-content");
    let tree = rig.slot();
    write(&tree.join(".gitattributes"), "*.crlf text eol=crlf\n");
    write(&tree.join(".gitignore"), "out/\n");
    write(&tree.join("run.sh"), "#!/bin/sh\n");
    rig.git(&tree, &["add", "-A"]);
    rig.git(&tree, &["commit", "-q", "-m", "seed"]);
    write(&tree.join("a.txt"), "내 것\n");
    write(&tree.join("새 [파일].txt"), "새것\n");
    write(&tree.join("w.crlf"), "하나\r\n둘\r\n");
    std::fs::remove_file(tree.join("dir/c.txt")).unwrap();
    let unix_files: &[&str] = if cfg!(unix) { &["run.sh", "link"] } else { &[] };
    let files = [&["a.txt", "새 [파일].txt", "w.crlf", "dir/c.txt"], unix_files].concat();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(tree.join("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink("a.txt", tree.join("link")).unwrap();
    }
    // 남의 변경, 남이 올려 둔 것, 남의 새 파일.
    write(&tree.join("b.txt"), "남의 것\n");
    rig.git(&tree, &["add", "b.txt"]);
    write(&tree.join("others.txt"), "남의 새것\n");

    let before = slot_state(&rig);
    let made = content(&rig, &files);
    let copy = laid(&rig, &made);
    assert_eq!(copy, copy_path(&rig.home, SLOT));
    assert_eq!((read(&copy.join("a.txt")).as_str(), read(&copy.join("b.txt")).as_str()), ("내 것\n", "b\n"));
    assert_eq!(read(&copy.join("새 [파일].txt")), "새것\n");
    assert_eq!(std::fs::read(copy.join("w.crlf")).unwrap(), "하나\r\n둘\r\n".as_bytes());
    assert!(!copy.join("others.txt").exists() && !copy.join("dir/c.txt").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(copy.join("run.sh")).unwrap().permissions().mode() & 0o111, 0o111);
        assert_eq!(std::fs::read_link(copy.join("link")).unwrap(), Path::new("a.txt"));
    }
    assert_eq!(slot_state(&rig), before);

    // 앞 시험이 남긴 파일은 없어지고 무시되는 것(빌드 산출)은 다음 시험이 다시 쓴다.
    write(&copy.join("left.txt"), "남음\n");
    write(&copy.join("a.txt"), "시험이 바꿈\n");
    write(&copy.join("out/built"), "산출\n");
    laid(&rig, &made);
    assert_eq!((copy.join("left.txt").exists(), read(&copy.join("a.txt")).as_str(), copy.join("out/built").exists()), (false, "내 것\n", true));

    let CommitOutcome::Made { sha, .. } = commit(&rig, &files, &made) else { panic!("커밋하지 못했다") };
    assert_eq!(rig.git(&tree, &["rev-parse", &format!("{sha}^{{tree}}")]).trim(), made.tree);
    assert_eq!(rig.git(&tree, &["status", "--porcelain"]), "M  b.txt\n?? others.txt\n");
    let before = slot_state(&rig);
    assert!(remove(&rig.home, SLOT).unwrap() && !copy.exists());
    assert!(!remove(&rig.home, SLOT).unwrap());
    assert_eq!(slot_state(&rig), before);
}

/// 시험한 뒤 바뀐 파일은 커밋하지 않는다. 남의 파일이 바뀐 것은 상관없다.
#[test]
fn a_change_after_the_test_is_not_committed() {
    let rig = SessionRig::new("copy-changed");
    let tree = rig.slot();
    write(&tree.join("a.txt"), "하나\n");
    let tested = content(&rig, &["a.txt"]);
    write(&tree.join("b.txt"), "남의 것\n");
    write(&tree.join("a.txt"), "둘\n");
    let before = slot_state(&rig);
    assert_eq!(commit(&rig, &["a.txt"], &tested), CommitOutcome::Changed(vec!["a.txt".into()]));
    assert_eq!(slot_state(&rig), before);
    // 시험이 끝난 뒤에 만들어 둔 내용을 받아도 같다.
    let now = content(&rig, &["a.txt"]);
    assert_eq!(commit_now(&rig, &["a.txt"], &tested, Some(now.clone())), CommitOutcome::Changed(vec!["a.txt".into()]));
    assert_eq!(slot_state(&rig), before);
    // 그 뒤에 또 바뀌었으면 커밋이 시험한 것과 다르다고 말한다.
    write(&tree.join("a.txt"), "셋\n");
    let CommitOutcome::Differs { paths, .. } = commit_now(&rig, &["a.txt"], &now, Some(now.clone())) else { panic!("다른 내용이 시험한 것으로 커밋됐다") };
    assert_eq!(paths, ["a.txt"]);
    write(&tree.join("a.txt"), "하나\n");
    let tested = content(&rig, &["a.txt"]);
    assert!(matches!(commit_now(&rig, &["a.txt"], &tested, Some(tested.clone())), CommitOutcome::Made { .. }));
}

/// 바꾼 파일이 없으면 HEAD 그대로다. 첫 커밋 앞이면 HEAD 를 읽지 못한 까닭이다.
#[test]
fn no_files_mean_the_content_of_head() {
    let rig = SessionRig::new("copy-head");
    let tree = rig.slot();
    write(&tree.join("a.txt"), "남의 것\n");
    let head = content(&rig, &[]);
    let id = |name: &str| rig.git(&tree, &["rev-parse", name]).trim().to_string();
    assert_eq!((head.commit, head.tree, head.inner.len()), (id("HEAD"), id("HEAD^{tree}"), 0));
    rig.git(&tree, &["symbolic-ref", "HEAD", "refs/heads/none"]);
    let error = rig.with_ctx(|ctx| content_of(ctx, SLOT, &tree, &[]).unwrap_err());
    let pm_core::exit::PmError::Engine(error) = error else { panic!("엔진 오류여야 한다") };
    let text = error.lines().join("\n");
    assert!(text.contains("'rev-parse', 'HEAD']' returned non-zero exit status 128"), "{text}");
}

/// 끊긴 앞 시도가 남긴 잠금과 반쯤 만든 폴더는 다음 준비가 치운다. 사본은 슬롯마다 하나뿐이다.
#[test]
fn an_interrupted_copy_is_made_again() {
    let rig = SessionRig::new("copy-cut");
    let tree = rig.slot();
    write(&tree.join("a.txt"), "내 것\n");
    let made = content(&rig, &["a.txt"]);
    let copy = laid(&rig, &made);
    let half = |rig: &SessionRig| {
        let copy = laid(rig, &made);
        assert_eq!(read(&copy.join("a.txt")), "내 것\n");
        assert_eq!(rig.git(&copy, &["status", "--porcelain"]), "");
    };
    write(&copy.join(".git/index.lock"), "");
    half(&rig);
    std::fs::remove_file(copy.join(".git/HEAD")).unwrap();
    half(&rig);
    std::fs::remove_dir_all(&copy).unwrap();
    write(&copy.join("a.txt"), "git 이 없는 폴더\n");
    half(&rig);
    assert_eq!(std::fs::read_dir(copy.parent().unwrap()).unwrap().count(), 1);
}

/// 받은 폴더를 줄인 슬롯이면 사본도 그 폴더만 꺼낸다.
#[test]
fn the_copy_takes_only_the_folders_of_the_slot() {
    let rig = SessionRig::new("copy-folders");
    let tree = rig.slot();
    write(&tree.join("other/d.txt"), "d\n");
    rig.git(&tree, &["add", "-A"]);
    rig.git(&tree, &["commit", "-q", "-m", "other"]);
    rig.git(&tree, &["sparse-checkout", "set", "--cone", "--", "dir"]);
    write(&tree.join("a.txt"), "내 것\n");
    let made = content(&rig, &["a.txt"]);
    let copy = laid(&rig, &made);
    assert_eq!((copy.join("dir/c.txt").exists(), copy.join("a.txt").exists(), copy.join("other").exists()), (true, true, false));
    // 제한을 풀면 다시 모두 꺼낸다.
    rig.git(&tree, &["sparse-checkout", "disable"]);
    laid(&rig, &made);
    assert!(copy.join("other/d.txt").exists());
}

/// 안쪽 저장소 `inner` 가 등록된 슬롯. 안쪽은 브랜치 없는 커밋에 있다.
fn with_inner(tag: &str) -> SessionRig {
    let rig = SessionRig::new(tag);
    let (tree, inner) = (rig.slot(), rig.slot().join("inner"));
    write(&inner.join("f.txt"), "처음\n");
    write(&inner.join("g.txt"), "g\n");
    for args in [&["init", "-q"][..], &["symbolic-ref", "HEAD", "refs/heads/main"], &["add", "-A"], &["commit", "-q", "-m", "inner"], &["checkout", "-q", "--detach"]] {
        rig.git(&inner, args);
    }
    write(&tree.join(".gitmodules"), "[submodule \"inner\"]\n\tpath = inner\n\turl = ./inner\n");
    rig.git(&tree, &["add", ".gitmodules", "inner"]);
    rig.git(&tree, &["submodule", "-q", "init", "inner"]);
    rig.git(&tree, &["commit", "-q", "-m", "inner"]);
    rig
}

/// 안쪽 저장소의 변경은 안쪽의 작업 브랜치에 먼저 커밋되고 바깥 커밋이 그것을 가리킨다. 사본도 그 내용이다.
#[test]
fn inner_changes_are_committed_from_the_inside() {
    let rig = with_inner("copy-inner");
    let (tree, inner) = (rig.slot(), rig.slot().join("inner"));
    let base = rig.git(&inner, &["rev-parse", "HEAD"]).trim().to_string();
    write(&inner.join("f.txt"), "고침\n");
    write(&inner.join("g.txt"), "남의 것\n");
    write(&tree.join("a.txt"), "바깥\n");
    let paths: Vec<String> = rig.with_ctx(|ctx| slot_changes(ctx.git, &tree).unwrap()).into_iter().map(|change| change.path).collect();
    assert_eq!(paths, ["a.txt", "inner/f.txt", "inner/g.txt"]);
    let files = ["a.txt", "inner/f.txt"];
    let before = (slot_state(&rig), rig.git(&inner, &["for-each-ref"]), rig.git(&inner, &["status", "--porcelain"]));
    let made = content(&rig, &files);
    let copy = laid(&rig, &made);
    assert_eq!((read(&copy.join("inner/f.txt")).as_str(), read(&copy.join("inner/g.txt")).as_str(), read(&copy.join("a.txt")).as_str()), ("고침\n", "g\n", "바깥\n"));
    assert_eq!((slot_state(&rig), rig.git(&inner, &["for-each-ref"]), rig.git(&inner, &["status", "--porcelain"])), before);

    assert_eq!(rig.with_ctx(|ctx| inner_branch_problem(ctx.git, &tree, BRANCH, &owned(&files)).unwrap()), None);
    assert!(matches!(commit(&rig, &files, &made), CommitOutcome::Made { .. }));
    let now = rig.git(&inner, &["rev-parse", "HEAD"]).trim().to_string();
    assert_ne!(now, base);
    assert_eq!(rig.git(&inner, &["symbolic-ref", "--short", "HEAD"]).trim(), BRANCH);
    assert_eq!(rig.git(&inner, &["rev-parse", "main"]).trim(), base, "안쪽의 다른 브랜치는 그대로다");
    assert!(rig.git(&tree, &["ls-tree", "HEAD", "inner"]).contains(&now));
    assert_eq!(rig.git(&inner, &["status", "--porcelain"]), " M g.txt\n");
    assert_eq!(rig.git(&tree, &["show", "--name-only", "--format=", "HEAD"]), "a.txt\ninner\n");
}

/// 안쪽의 작업 브랜치에 지금 커밋에 없는 커밋이 있으면 올리지 않는다.
#[test]
fn a_diverged_inner_branch_is_refused() {
    let rig = with_inner("copy-diverged");
    let (tree, inner) = (rig.slot(), rig.slot().join("inner"));
    for args in [&["checkout", "-q", "-b", BRANCH][..], &["commit", "-q", "--allow-empty", "-m", "다른 일"], &["checkout", "-q", "--detach", "main"]] {
        rig.git(&inner, args);
    }
    write(&inner.join("f.txt"), "고침\n");
    let problem = |files: &[&str]| rig.with_ctx(|ctx| inner_branch_problem(ctx.git, &tree, BRANCH, &owned(files)).unwrap());
    assert!(problem(&["inner/f.txt"]).is_some_and(|text| text.contains("inner") && text.contains(BRANCH)));
    assert_eq!(problem(&["a.txt"]), None, "안쪽을 고치지 않은 커밋은 막지 않는다");
}

/// 파일, 폴더, 링크가 자리를 바꾼 변경은 시험한 트리 그대로 커밋된다. 거절되면 index 가 처음과 같다.
#[test]
fn files_folders_and_links_that_trade_places_are_committed() {
    let scene = |tag: &str, change: &dyn Fn(&Path), files: &[&str]| {
        let rig = SessionRig::new(tag);
        let tree = rig.slot();
        for (path, text) in [("one", "파일\n"), ("two/a.txt", "a\n"), ("two/b.txt", "b\n"), ("kept/a.txt", "남음\n")] {
            write(&tree.join(path), text);
        }
        rig.git(&tree, &["add", "-A"]);
        rig.git(&tree, &["commit", "-q", "-m", "seed"]);
        write(&tree.join("b.txt"), "남의 것\n");
        rig.git(&tree, &["add", "b.txt"]);
        change(&tree);
        let before = slot_state(&rig);
        let made = content(&rig, files);
        // 커밋 훅이 거절하면 index 와 파일은 그대로다.
        let hook = tree.join(".git/hooks/pre-commit");
        crate::fake_exec::write_executable(&hook, "#!/bin/sh\nexit 1\n".to_string());
        assert!(matches!(commit(&rig, files, &made), CommitOutcome::Refused(_)), "{tag}");
        assert_eq!(slot_state(&rig), before, "{tag}");
        std::fs::remove_file(&hook).unwrap();
        let CommitOutcome::Made { sha, .. } = commit(&rig, files, &made) else { panic!("{tag}") };
        assert_eq!(rig.git(&tree, &["rev-parse", &format!("{sha}^{{tree}}")]).trim(), made.tree, "{tag}");
        assert_eq!(rig.git(&tree, &["status", "--porcelain"]), "M  b.txt\n", "{tag}");
        laid(&rig, &made);
        rig.git(&tree, &["ls-tree", "-r", "--name-only", "HEAD"])
    };
    let swapped = scene(
        "swap",
        &|tree| {
            std::fs::remove_file(tree.join("one")).unwrap();
            write(&tree.join("one/x.txt"), "x\n");
            std::fs::remove_dir_all(tree.join("two")).unwrap();
            write(&tree.join("two"), "이제 파일\n");
        },
        &["one", "one/x.txt", "two", "two/a.txt", "two/b.txt"],
    );
    assert_eq!(swapped, "a.txt\nb.txt\ndir/c.txt\nkept/a.txt\none/x.txt\ntwo\n");
    #[cfg(unix)]
    for (tag, target) in [("link-inside", "kept"), ("link-outside", "../../..")] {
        let linked = scene(
            tag,
            &|tree| {
                std::fs::remove_dir_all(tree.join("two")).unwrap();
                std::os::unix::fs::symlink(target, tree.join("two")).unwrap();
            },
            &["two", "two/a.txt", "two/b.txt"],
        );
        assert_eq!(linked, "a.txt\nb.txt\ndir/c.txt\nkept/a.txt\none\ntwo\n", "{tag}");
    }
}
