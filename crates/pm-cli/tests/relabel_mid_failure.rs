//! 접두 고쳐 쓰기의 도중 실패와 점유 거절 — 실제 `pm` 을 홈 git 이 있는 인라인 임시 홈에서 돌린다.
//!
//! - 읽기 전용 폴더(Unix 권한 0555)에서 멈출 때 남는 상태와 되돌리는 법 줄이 첫 쓰기 전에 나오는지(Python 판과 다른 동작, 라운드 기록).
//! - 앞선 실패가 남긴 임시 이름(`.relabel-N.tmp`)이 있으면 아무것도 쓰지 않고 거절하는지.

use crate::common;

#[cfg(unix)]
use common::load;
use common::{map, s, Home};
#[cfg(unix)]
use std::path::{Path, PathBuf};

#[cfg(unix)]
const REVERT_LINE: &str = "  legacy(board-git 미분리) — board 변경은 홈 git 에 함께 있다. 되돌리려면 홈 git 으로 revert.";
const WIKI_TEXT: &str = "refs [[T-foo-001]] and T-foo-002\n";

/// 홈 git 이 있는 인라인 홈 — 티켓 `T-foo-001`·`T-foo-002`, 라운드 폴더 `rounds/T-foo-001`, 위키 글 하나. 모두 커밋한다.
fn home(tag: &str) -> Home {
    let home = Home::inline(tag, Some("alice"));
    for tid in ["T-foo-001", "T-foo-002"] {
        let fm = map(vec![("id", s(tid)), ("title", s("t")), ("status", s("open")), ("created", s("2026-07-01"))]);
        common::dump(&home.tickets().join("open").join(format!("{tid}-slug.md")), &fm, &format!("# {tid} — t\n"));
    }
    let round = ["rounds", "T-foo-001", "01-developer.md"].iter().fold(home.tickets(), |path, part| path.join(part));
    std::fs::create_dir_all(round.parent().unwrap()).unwrap();
    std::fs::write(&round, "## 구현 보충 (developer · 2026-07-01)\n\nT-foo-001 을 고쳤다.\n").unwrap();
    home.write(".project_manager/wiki/decisions/0001-x.md", WIKI_TEXT);
    home.git(&home.root, &["init", "-q"]);
    home.git(&home.root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    home.git(&home.root, &["add", "-A"]);
    home.git(&home.root, &["commit", "-qm", "seed"]);
    home
}

#[cfg(unix)]
fn open_names(home: &Home) -> Vec<String> {
    let mut found: Vec<String> =
        std::fs::read_dir(home.tickets().join("open")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    found.sort();
    found
}

fn wiki(home: &Home) -> String {
    std::fs::read_to_string(home.pm_dir().join("wiki").join("decisions").join("0001-x.md")).unwrap()
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// 시험이 끝나면(실패해도) 권한을 되돌려 임시 폴더를 지울 수 있게 한다.
#[cfg(unix)]
struct Restore(PathBuf);

#[cfg(unix)]
impl Drop for Restore {
    fn drop(&mut self) {
        set_mode(&self.0, 0o755);
    }
}

/// 티켓 폴더가 읽기 전용이면 고쳐 쓰기 단계에서 그 폴더의 첫 파일(원자 쓰기의 임시 파일)을 만들지 못해 엔진 오류(1)로 끝난다. 되돌리는
/// 법 줄은 그 전에 나오고, 이름 순으로 그 폴더 앞의 위키 글만 새 ID 로 바뀌며 티켓 이름·머리말은 그대로다. 권한을 되돌린 뒤 같은 명령은
/// 끝까지 간다.
#[cfg(unix)]
#[test]
fn relabel_readonly_ticket_folder_prints_revert_line_then_engine_error() {
    let home = home("midro");
    let open = home.tickets().join("open");
    set_mode(&open, 0o555);
    let restore = Restore(open.clone());
    let run = home.pm(&["prefix", "rename", "foo", "bar", "--user-ack", "bar"]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.out.lines().any(|line| line == REVERT_LINE), "{}", run.out);
    let first = run.err.lines().next().unwrap_or("");
    assert!(first.starts_with("[엔진 오류] PermissionError"), "{}", run.err);
    assert_eq!(open_names(&home), ["T-foo-001-slug.md", "T-foo-002-slug.md"]);
    for tid in ["T-foo-001", "T-foo-002"] {
        assert_eq!(load(&open.join(format!("{tid}-slug.md"))).0.get("id"), Some(&s(tid)));
    }
    assert_eq!(wiki(&home), "refs [[T-bar-001]] and T-bar-002\n");
    drop(restore);
    let again = home.pm(&["prefix", "rename", "foo", "bar", "--user-ack", "bar"]);
    assert_eq!(again.code, 0, "{again:?}");
    assert_eq!(open_names(&home), ["T-bar-001-slug.md", "T-bar-002-slug.md"]);
    assert_eq!(load(&open.join("T-bar-001-slug.md")).0.get("id"), Some(&s("T-bar-001")));
}

/// 라운드 폴더의 부모가 읽기 전용이면 고쳐 쓰기와 티켓 둘의 첫 단계 이름 바꾸기(임시 이름)까지 간 뒤 라운드 폴더의 임시 이름으로 옮기지
/// 못해 엔진 오류(1)로 끝난다. 오류 글은 두 경로를 적고, 티켓 둘은 `.relabel-0.tmp`·`.relabel-1.tmp` 로 숨은 채 남는다.
#[cfg(unix)]
#[test]
fn relabel_readonly_rounds_parent_leaves_tickets_under_temp_names() {
    let home = home("midrounds");
    let rounds = home.tickets().join("rounds");
    set_mode(&rounds, 0o555);
    let _restore = Restore(rounds.clone());
    let run = home.pm(&["prefix", "rename", "foo", "bar", "--user-ack", "bar"]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.out.lines().any(|line| line == REVERT_LINE), "{}", run.out);
    assert!(run.err.starts_with("[엔진 오류] PermissionError"), "{}", run.err);
    let source = pm_infra::paths::display(&rounds.join("T-foo-001"));
    let target = pm_infra::paths::display(&rounds.join(".relabel-2.tmp"));
    assert!(run.err.contains(&source) && run.err.contains(&target), "{}", run.err);
    assert_eq!(open_names(&home), [".relabel-0.tmp", ".relabel-1.tmp"]);
    assert_eq!(load(&home.tickets().join("open").join(".relabel-0.tmp")).0.get("id"), Some(&s("T-bar-001")));
    assert!(rounds.join("T-foo-001").is_dir());
    assert_eq!(wiki(&home), "refs [[T-bar-001]] and T-bar-002\n");
}

/// 앞선 실패가 남긴 임시 이름(`.relabel-0.tmp`)이 이름 바꾸기 자리를 차지하면 점유 거절(1)로 끝나고 아무것도 쓰지 않는다. 거절 글은 그
/// 경로와 다음 할 일을 적고, 되돌리는 법 줄은 나오지 않는다.
#[test]
fn relabel_leftover_temp_name_aborts_before_any_write() {
    let home = home("midleft");
    let leftover = home.tickets().join("open").join(".relabel-0.tmp");
    std::fs::write(&leftover, "---\nid: T-foo-009\ntitle: 숨은 티켓\n---\n# T-foo-009\n").unwrap();
    let run = home.pm(&["prefix", "rename", "foo", "bar", "--user-ack", "bar"]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.err.contains("[중단] rename 대상 경로가 이미 존재") && run.err.contains(".relabel-0.tmp"), "{}", run.err);
    assert!(run.err.contains("앞선 실패가 남긴 파일일 수 있다"), "{}", run.err);
    assert!(!run.out.contains("legacy(board-git 미분리)"), "{}", run.out);
    // 잠금 파일(`.local`)은 보드 밖이라 뺀다.
    let status = home.git(&home.root, &["status", "--porcelain", "--untracked-files=all", "--", ".project_manager/wiki"]);
    assert_eq!(status, "?? .project_manager/wiki/tickets/open/.relabel-0.tmp\n");
    assert_eq!(wiki(&home), WIKI_TEXT);
}
