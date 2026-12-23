//! 이름 바꾸기가 두 저장소(board, PM 홈)에 걸칠 때의 도중 실패. 실제 `pm` 을 원격이 있는 두 저장소의 임시 홈에서 돌린다.
//!
//! - 어느 저장소든 쓰지 못하는 폴더가 있으면 두 원격과 모든 파일이 처음과 같다(Unix 권한 0555).
//! - board 가 올라간 뒤 PM 홈 차례에서 끊기면 다음 명령이 PM 홈을 이어 맞춘다.
#![cfg(unix)]

use crate::common;

use common::{load, map, s, Home};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

const WIKI: &str = ".project_manager/wiki/decisions/0001-x.md";
const WIKI_TEXT: &str = "refs [[T-foo-001]] and T-foo-002\n";
const WIKI_NEW: &str = "refs [[T-bar-001]] and T-bar-002\n";
const LOG: &str = ".project_manager/wiki/log/current.md";
const RENAME: [&str; 6] = ["prefix", "rename", "foo", "bar", "--user-ack", "bar"];

/// 티켓 `T-foo-001`, `T-foo-002`, 라운드 하나(board 저장소)와 그 번호를 적은 위키 글(PM 홈 저장소). 두 저장소 모두 원격이 있다.
fn home(tag: &str) -> Home {
    let home = Home::board_git(tag, Some("alice"), true);
    for tid in ["T-foo-001", "T-foo-002"] {
        let fm = map(vec![("id", s(tid)), ("title", s("t")), ("status", s("open")), ("created", s("2026-07-01"))]);
        home.put(tid, "open", &fm, &format!("# {tid} — t\n"));
    }
    let round = home.tickets().join("rounds/T-foo-001/01-developer.md");
    std::fs::create_dir_all(round.parent().unwrap()).unwrap();
    std::fs::write(&round, "## 구현 보충 (developer · 2026-07-01)\n\nT-foo-001 을 고쳤다.\n").unwrap();
    home.share(&round);
    home.write(WIKI, WIKI_TEXT);
    home.write(LOG, "# log\n");
    home.with_home_remote();
    home
}

fn open_names(home: &Home) -> Vec<String> {
    let mut found: Vec<String> =
        std::fs::read_dir(home.tickets().join("open")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    found.retain(|name| name.starts_with("T-"));
    found.sort();
    found
}

fn wiki(home: &Home) -> String {
    std::fs::read_to_string(home.root.join(WIKI)).unwrap()
}

/// 두 저장소의 (작업 폴더 상태, HEAD, 원격 main).
fn both(home: &Home) -> Vec<String> {
    let home_remote = home.tmp.0.join("home-remote.git");
    [(&home.board_root, &home.remote()), (&home.root, &home_remote)]
        .into_iter()
        .flat_map(|(repo, bare)| {
            [home.git(repo, &["status", "--porcelain", "-uall"]), home.git(repo, &["rev-parse", "HEAD"]), home.git(bare, &["rev-parse", "main"])]
        })
        .collect()
}

/// 시험이 끝나면(실패해도) 권한을 되돌려 임시 폴더를 지울 수 있게 한다.
struct ReadOnly(PathBuf);

impl ReadOnly {
    fn new(folder: &Path) -> ReadOnly {
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o555)).unwrap();
        ReadOnly(folder.to_path_buf())
    }
}

impl Drop for ReadOnly {
    fn drop(&mut self) {
        std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn refused_then_done(tag: &str, folder: impl Fn(&Home) -> PathBuf) {
    let home = home(tag);
    let before = both(&home);
    let locked = ReadOnly::new(&folder(&home));
    let run = home.pm(&RENAME);
    assert_eq!((run.code, run.out.contains("적용 완료")), (1, false), "{run:?}");
    assert!(run.err.contains("멈춤: 이 PC 에 쓸 수 없다: "), "{}", run.err);
    assert_eq!(both(&home), before);
    assert_eq!((open_names(&home), wiki(&home).as_str()), (vec!["T-foo-001-t.md".into(), "T-foo-002-t.md".into()], WIKI_TEXT));
    drop(locked);
    let again = home.pm(&RENAME);
    assert_eq!(again.code, 0, "{again:?}");
    assert_eq!((open_names(&home), wiki(&home).as_str()), (vec!["T-bar-001-t.md".into(), "T-bar-002-t.md".into()], WIKI_NEW));
    assert_eq!(load(&home.tickets().join("open/T-bar-001-t.md")).0.get("id"), Some(&s("T-bar-001")));
    assert!(home.tickets().join("rounds/T-bar-001/01-developer.md").is_file() && !home.tickets().join("rounds/T-foo-001").exists());
}

#[test]
fn a_read_only_board_folder_changes_neither_repository() {
    refused_then_done("mid-board", |home| home.tickets().join("open"));
}

#[test]
fn a_read_only_home_folder_changes_neither_repository() {
    refused_then_done("mid-home", |home| home.root.join(".project_manager/wiki/decisions"));
}

/// PM 홈을 올리기 직전에 `pm` 이 죽는다(push 훅이 죽인다). board 는 이미 올라갔고, PM 홈 문서는 다음 명령이 이어서 고치고 올린다.
#[test]
fn a_kill_between_the_two_repositories_is_continued() {
    let home = home("mid-kill");
    let hook = home.root.join(".git/hooks/pre-push");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    common::fake_exec::write_executable(&hook, "#!/bin/sh\nkill -9 $(ps -o ppid= -p $PPID)\nexit 1\n");
    let mut cmd = common::hermetic(env!("CARGO_BIN_EXE_pm"), &home.tmp);
    cmd.arg("--home").arg(&home.root).arg("board").args(RENAME).current_dir(&home.root);
    let output = cmd.output().unwrap();
    assert_eq!(output.status.code(), None, "{}", String::from_utf8_lossy(&output.stderr));
    std::fs::remove_file(&hook).unwrap();
    assert_eq!(open_names(&home), ["T-bar-001-t.md", "T-bar-002-t.md"]);
    let mut cmd = common::hermetic(env!("CARGO_BIN_EXE_pm"), &home.tmp);
    cmd.arg("--home").arg(&home.root).args(["log", "add", "fix", "다음", "글"]).current_dir(&home.root);
    let output = cmd.output().unwrap();
    let errors = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "{errors}");
    assert!(errors.contains("앞 명령이 올린 기록에 이 PC 를 맞췄다: "), "{errors}");
    assert_eq!(wiki(&home), WIKI_NEW);
    assert_eq!(home.git(&home.tmp.0.join("home-remote.git"), &["show", &format!("main:{WIKI}")]), WIKI_NEW);
    assert_eq!(home.git(&home.root, &["status", "--porcelain", "--", ".project_manager/wiki"]), "");
}
