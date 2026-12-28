//! 시험이 받는 홈의 사본(`common/saved.rs`)이 다른 시험의 폴더를 가리키지 않고, 그 자리에서 만든 홈처럼 움직이는지.

use crate::bridge_records::same_number_homes;
use crate::common::{git, hermetic, Home, Tmp};
use crate::finish_close::Fx;
use crate::session_support::{with_lessons, write, CLUSTER, PM_SESSION, SLOT};
use crate::slot_home::{Layout, SlotHome};
use std::path::{Path, PathBuf};

/// 임시 폴더 이름의 머리.
const FOLDERS: [&str; 2] = ["pmcli-", "pmclose-"];

/// `own` 이 아닌 임시 폴더의 이름들.
fn strangers(text: &[u8], own: &str) -> Vec<String> {
    let text = String::from_utf8_lossy(text);
    let places = FOLDERS.iter().flat_map(|head| text.match_indices(head)).map(|(at, _)| at);
    places.filter(|at| !text[*at..].starts_with(own)).map(|at| text[at..].chars().take(80).collect()).collect()
}

/// `folder` 아래의 모든 파일과 git 저장소들.
fn walk(folder: &Path, files: &mut Vec<PathBuf>, repos: &mut Vec<PathBuf>) {
    if folder.join("objects").is_dir() {
        repos.push(folder.to_path_buf());
    }
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            walk(&path, files, repos);
        } else {
            files.push(path);
        }
    }
}

/// 파일 어디에도 남의 폴더가 없다. 그 안의 git 저장소들이다.
fn own_files(tmp: &Tmp) -> Vec<PathBuf> {
    let own = tmp.0.file_name().unwrap().to_str().unwrap();
    let (mut files, mut repos) = (Vec::new(), Vec::new());
    walk(&tmp.0, &mut files, &mut repos);
    // 시험이 쥔 잠금은 Windows 에서 읽지 못한다. `pm` 의 hard link 는 시험 폴더의 것이 아니다.
    let skipped = |file: &Path| file.extension().is_some_and(|extension| extension == "lock") || *file == crate::common::isolated_install(&tmp.0);
    for file in files.iter().filter(|file| !skipped(file)) {
        assert_eq!(strangers(&std::fs::read(file).unwrap(), own), Vec::<String>::new(), "{}", file.display());
    }
    repos
}

/// git 이 담은 글에는 어느 시험 폴더의 이름도 없다. 있으면 사본에서 파일과 커밋이 어긋난다. 저장소의 수를 준다.
fn stands_alone(tmp: &Tmp) -> usize {
    let repos = own_files(tmp);
    for repo in &repos {
        let shown = hermetic("git", tmp).arg("--git-dir").arg(repo).args(["cat-file", "--batch-all-objects", "--batch", "--buffer"]).output().unwrap();
        assert!(shown.status.success() && !shown.stdout.is_empty(), "{}", repo.display());
        assert_eq!(strangers(&shown.stdout, "없음"), Vec::<String>::new(), "{}", repo.display());
        git(tmp, &tmp.0, &["--git-dir", repo.to_str().unwrap(), "fsck", "--no-dangling"]);
    }
    repos.len()
}

/// 사본 둘을 함께 두고 한쪽을 고쳐도 다른 쪽은 그대로다. 작업 폴더의 연결과 대여 기록은 자기 폴더를 가리킨다.
#[test]
fn a_copied_home_stands_on_its_own() {
    let labs = ["saved-first", "saved-second"].map(|tag| with_lessons(tag).0);
    for lab in &labs {
        let tmp = &lab.slots.tmp;
        assert_eq!(stands_alone(tmp), 6, "PM 홈, board 와 그 원격, 코드 저장소와 그 원격, 시험 사본");
        let listed = lab.slots.git(&lab.slot(), &["worktree", "list", "--porcelain"]).replace('\\', "/");
        assert!(listed.contains(&format!("{}/home/{SLOT}\n", tmp.0.file_name().unwrap().to_str().unwrap())), "{listed}");
        for repo in [&lab.home, &lab.slot(), &lab.shop_remote()] {
            assert_eq!(lab.slots.git(repo, &["status", "--porcelain", "-uno"]), "", "{}", repo.display());
        }
    }
    let [first, second] = &labs;
    let before = (second.slots.leases(), second.slot_commits(), second.slots.board_commits());
    first.shell(PM_SESSION, &format!("pm finish --cluster {CLUSTER} --task main --why '쿠폰 칸이 필요하다'")).ok();
    write(&first.home.join("only-first.txt"), "x");
    assert_eq!((second.slots.leases(), second.slot_commits(), second.slots.board_commits()), before);
    assert!(!second.home.join("only-first.txt").exists() && second.board().join("tickets/claimed/T-0001-x.md").exists());
}

/// 다른 틀의 사본도 남의 폴더를 가리키지 않고 커밋과 어긋나지 않는다.
#[test]
fn every_copied_fixture_names_only_its_own_folder() {
    for (layout, repos) in [(Layout::A, 1), (Layout::N, 2), (Layout::B, 3)] {
        assert_eq!(stands_alone(&SlotHome::new("saved-slot", layout).tmp), repos);
    }
    assert_eq!(stands_alone(&Home::inline("saved-inline", Some("alice")).tmp), 1);
    assert_eq!(stands_alone(&Home::board_git("saved-board", Some("alice"), true).tmp), 3);
    let fx = Fx::new("saved-close");
    assert_eq!(stands_alone(&fx.tmp), 5);
    for repo in [&fx.root, &fx.board, &fx.work, &fx.integration] {
        assert_eq!(fx.porcelain(repo), "", "{}", repo.display());
    }
    // 1.11 의 홈은 처음의 커밋에 자기 경로가 있다. 지금의 커밋은 파일과 같아야 한다.
    let (first, second) = same_number_homes("saved-bridge", true, "C-two", true);
    own_files(&first.tmp);
    for home in [&first, &second] {
        assert_eq!(git(&home.tmp, &home.home, &["status", "--porcelain", "--", ".project_manager/areas.md"]), "");
    }
}
