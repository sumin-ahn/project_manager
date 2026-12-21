//! 빌드 정체의 감시 목록(R6-07 설계 7.4절, 리뷰 F-002) — `build_commit.rs` 의 `watched_files` 가 빌드 때 낸 경로 가운데 하나가, 그 뒤 커밋이
//! 바꾸거나 새로 만드는 파일 자신이거나 그 조상 폴더여야 cargo 가 `build.rs` 를 다시 돌려 정체가 새 HEAD 로 바뀐다. 낸 경로는 모두 있어야
//! 한다(없는 경로는 cargo 가 빌드마다 다시 돌린다). 시험 폴더에 만든 저장소에서 함수만 부른다(실제 `cargo build` 를 돌리지 않는다).

mod common;

#[allow(dead_code)]
#[path = "../build_commit.rs"]
mod build_script;

use common::Tmp;
use std::path::{Path, PathBuf};

/// 그 저장소(작업 폴더)에서 git 이 푼 절대 경로.
fn git_path(tmp: &Tmp, dir: &Path, name: &str) -> PathBuf {
    dir.join(common::git(tmp, dir, &["rev-parse", "--git-path", name]).trim_end())
}

/// 감시 목록을 내고 모든 경로가 있는지 본다.
fn watched(case: &str, dir: &Path) -> Vec<PathBuf> {
    let paths = build_script::watched_files(dir).unwrap_or_else(|error| panic!("{case}: {error}"));
    for path in &paths {
        assert!(path.exists(), "{case}: 없는 경로를 감시한다(빌드마다 다시 돈다): {}", path.display());
    }
    paths
}

/// 빌드 때의 감시 목록 `before` 가 커밋이 바꾼 파일 `changed` 를 덮는지(그 파일이거나 조상 폴더).
fn assert_covered(case: &str, before: &[PathBuf], changed: &Path) {
    assert!(changed.is_file(), "{case}: 커밋이 만든 파일이 없다: {}", changed.display());
    assert!(before.iter().any(|path| changed.starts_with(path)), "{case}: {} 를 덮는 감시 경로가 없다: {before:?}", changed.display());
}

fn commit(tmp: &Tmp, dir: &Path, message: &str) {
    common::git(tmp, dir, &["commit", "-q", "--allow-empty", "-m", message]);
}

/// 사례(가지 ref 가 packed-refs 에만 있는 가지, `/` 가 든 가지, 떨어진 HEAD, 연결 작업 폴더의 가지)마다 빌드 때 목록을 내고 커밋한 뒤
/// 커밋이 바꾼 파일(가지 ref 파일 또는 그 작업 폴더의 HEAD)이 덮이는지 본다. 가지 ref 파일이 있을 때(pack 전)는 그 파일 자신을 낸다.
#[test]
fn watched_files_cover_a_new_loose_ref() {
    let tmp = Tmp::new("build-identity");
    // `build_commit.rs` 의 git 은 이 시험 프로세스 환경을 물려받는다 — 사용자 전역 설정을 읽지 않고 시험 폴더 위로 올라가지 않게 둔다(이 시험
    // 파일의 시험은 이것 하나라 다른 스레드가 환경을 읽지 않는다).
    std::env::set_var("HOME", tmp.gitconfig().parent().unwrap());
    std::env::remove_var("XDG_CONFIG_HOME");
    std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
    std::env::set_var("GIT_CEILING_DIRECTORIES", tmp.ceiling());
    let repo = tmp.0.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    common::git(&tmp, &repo, &["init", "-q"]);
    common::git(&tmp, &repo, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    commit(&tmp, &repo, "first");

    // 가지 ref 파일이 있으면 그 파일 자신을 낸다.
    let main_ref = git_path(&tmp, &repo, "refs/heads/main");
    assert!(watched("loose main", &repo).contains(&main_ref), "가지 ref 파일을 감시하지 않는다");

    // packed-refs 에만 있는 가지: 커밋이 가지 ref 파일을 새로 만든다.
    common::git(&tmp, &repo, &["pack-refs", "--all"]);
    assert!(!main_ref.exists(), "pack-refs 뒤에도 가지 ref 파일이 있다");
    let before = watched("packed main", &repo);
    commit(&tmp, &repo, "after pack");
    assert_covered("packed main", &before, &main_ref);

    // 이름에 `/` 가 든 가지(packed-refs 에만): 커밋이 `refs/heads/task/…` 아래에 파일을 만든다.
    common::git(&tmp, &repo, &["checkout", "-q", "-b", "task/slash-branch"]);
    common::git(&tmp, &repo, &["pack-refs", "--all"]);
    let before = watched("slash branch", &repo);
    commit(&tmp, &repo, "slash");
    assert_covered("slash branch", &before, &git_path(&tmp, &repo, "refs/heads/task/slash-branch"));

    // 떨어진 HEAD: 커밋이 HEAD 파일을 바꾼다.
    common::git(&tmp, &repo, &["checkout", "-q", "--detach"]);
    let before = watched("detached", &repo);
    commit(&tmp, &repo, "detached");
    assert_covered("detached", &before, &git_path(&tmp, &repo, "HEAD"));

    // 연결 작업 폴더(`git worktree`, git 폴더가 공용 저장소에 있다)의 packed 가지: ref 파일은 공용 저장소에 생긴다.
    let linked = tmp.0.join("linked");
    common::git(&tmp, &repo, &["worktree", "add", "-q", "-b", "wt/linked", &linked.display().to_string()]);
    common::git(&tmp, &linked, &["pack-refs", "--all"]);
    let before = watched("worktree branch", &linked);
    assert!(before.contains(&git_path(&tmp, &linked, "HEAD")), "연결 작업 폴더의 HEAD 를 감시하지 않는다: {before:?}");
    commit(&tmp, &linked, "linked");
    let linked_ref = git_path(&tmp, &linked, "refs/heads/wt/linked");
    assert!(linked_ref.starts_with(git_path(&tmp, &repo, "refs")), "가지 ref 가 공용 저장소에 있지 않다: {}", linked_ref.display());
    assert_covered("worktree branch", &before, &linked_ref);

    // 연결 작업 폴더의 떨어진 HEAD: 그 작업 폴더의 HEAD 파일(공용 저장소의 HEAD 가 아님)이 바뀐다.
    common::git(&tmp, &linked, &["checkout", "-q", "--detach"]);
    let before = watched("worktree detached", &linked);
    commit(&tmp, &linked, "linked detached");
    let linked_head = git_path(&tmp, &linked, "HEAD");
    assert_ne!(linked_head, git_path(&tmp, &repo, "HEAD"));
    assert_covered("worktree detached", &before, &linked_head);
}
