//! 접두 명령 — `prefix list/rename/strip/merge/delete`·`reid` (Python `test_board_prefix_relabel.py`·`test_board_reid.py`·
//! `test_board_prefix_delete.py` 의 사용자에게 보이는 동작 몫과 설계 9장의 다른 동작).

use crate::common;

use common::{map, s, seq, Home};
use pm_pycompat::pyyaml::Value;
use std::path::Path;
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

const LOCK_HOLD: Duration = Duration::from_millis(800);
const CHILD_LIMIT: Duration = Duration::from_secs(60);

/// 홈 git 이 있는 인라인 홈(고쳐 쓰기는 홈 git 상태를 읽는다) — 티켓 셋: `T-abc-001`·`T-abc-002`(open), `T-0001`(done).
fn home(tag: &str) -> Home {
    let home = Home::inline(tag, Some("alice"));
    ticket(&home, "T-abc-001", "open", "2026-01-02");
    ticket(&home, "T-abc-002", "open", "2026-01-01");
    ticket(&home, "T-0001", "done", "2026-01-03");
    home.write(".project_manager/wiki/log/note.md", "참조 T-abc-001, [[T-abc-002]], T-abc-0010 은 다른 ID\n");
    home.git(&home.root, &["init", "-q"]);
    home.git(&home.root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    home.git(&home.root, &["add", "-A"]);
    home.git(&home.root, &["commit", "-qm", "init"]);
    home
}

fn ticket(home: &Home, tid: &str, status: &str, created: &str) {
    let fm = map(vec![
        ("id", s(tid)),
        ("title", s("t")),
        ("status", s(status)),
        ("created", s(created)),
        ("claimed_by", Value::Null),
        ("depends_on", seq(&[])),
    ]);
    home.put(tid, status, &fm, &format!("\n# {tid} — t\n"));
}

fn note(home: &Home) -> String {
    std::fs::read_to_string(home.pm_dir().join("wiki/log/note.md")).unwrap()
}

fn names(dir: &Path) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir(dir)
        .map(|entries| entries.map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    found.retain(|name| name.starts_with("T-"));
    found.sort();
    found
}

/// dry-run 은 규모만 쓰고 파일은 그대로다.
#[test]
fn rename_dry_run_writes_nothing() {
    let home = home("pdry");
    let before = note(&home);
    let run = home.pm(&["prefix", "rename", "abc", "xyz", "--dry-run"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.contains("[dry-run] prefix rename abc → xyz — 2 ID 변경 ·"), "{}", run.out);
    assert!(run.out.contains("2 파일명 rename"), "{}", run.out);
    assert_eq!(note(&home), before);
    assert_eq!(names(&home.tickets().join("open")), ["T-abc-001-t.md", "T-abc-002-t.md"]);
}

/// 다른 동작 10 — 홈이 git 저장소가 아니면 고쳐 쓰기는 쓰기 전에 거절로 끝난다.
#[test]
fn relabel_without_home_git_fails_before_write() {
    let home = Home::inline("pnogit", Some("alice"));
    ticket(&home, "T-abc-001", "open", "2026-01-01");
    std::fs::remove_dir_all(home.root.join(".git")).unwrap();
    let run = home.pm(&["prefix", "merge", "abc", "--into", "none"]);
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with("[중단] PM 홈이 git 저장소가 아닙니다"), "{}", run.err);
    assert_eq!(names(&home.tickets().join("open")), ["T-abc-001-t.md"]);
}

/// board git 홈의 merge 는 옛·새 경로를 커밋 하나로 올린다.
#[test]
fn rename_on_board_git_commits_touched_paths() {
    let home = Home::board_git("pboard", Some("alice"), true);
    ticket(&home, "T-abc-001", "open", "2026-01-01");
    let run = home.pm(&["prefix", "merge", "abc", "--into", "none"]);
    assert_eq!(run.code, 0, "{}", run.err);
    let pushed = home.git(&home.remote(), &["rev-parse", "refs/heads/main"]);
    let files = home.git(&home.board_root, &["show", "--no-renames", "--name-only", "--format=", "HEAD"]);
    assert!(files.contains("tickets/open/T-0001-t.md") && files.contains("tickets/open/T-abc-001-t.md"), "{files}");
    assert_eq!(home.git(&home.board_root, &["rev-parse", "HEAD"]), pushed);
}

struct Spawned(Child);

impl Drop for Spawned {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// 설계와 다른 점 — board git 홈의 `delete` 는 비운 등록부를 커밋한다(Python 은 커밋하지 않아 다음 동기에도 원격에 오르지 않는다).
#[test]
fn delete_on_board_git_commits_registry() {
    let home = Home::board_git("pdelgit", Some("alice"), true);
    std::fs::write(home.board_root.join("areas.md"), "| repo | prefix |\n|---|---|\n| zrepo | zzz |\n").unwrap();
    home.git(&home.board_root, &["commit", "-qam", "zzz"]);
    home.git(&home.board_root, &["push", "-q"]);
    let run = home.pm(&["prefix", "delete", "zzz"]);
    assert_eq!(run.code, 0, "{}", run.err);
    let files = home.git(&home.board_root, &["show", "--name-only", "--format=%s", "HEAD"]);
    assert!(files.starts_with("prefix delete zzz\n") && files.contains("areas.md"), "{files}");
    let tracked = home.git(&home.board_root, &["show", "HEAD:areas.md"]);
    assert!(tracked.contains("zrepo") && !tracked.contains("zzz"), "{tracked}");
    assert_eq!(home.git(&home.board_root, &["status", "--porcelain", "--", "areas.md"]), "");
}

/// `prefix delete` 의 등록부 쓰기는 board 잠금 안이다 — 시험이 잠금을 쥔 동안 등록부가 그대로다.
#[test]
fn delete_writes_inside_board_lock() {
    let home = home("pdellock");
    let areas = home.pm_dir().join("areas.md");
    std::fs::write(&areas, "| repo | prefix |\n|---|---|\n| zrepo | zzz |\n").unwrap();
    home.git(&home.root, &["add", "-A"]);
    home.git(&home.root, &["commit", "-qm", "areas"]);
    let before = std::fs::read(&areas).unwrap();
    let mut child = None;
    pm_infra::fs::board_lock(&home.engine_home(), || {
        let mut cmd = common::hermetic(env!("CARGO_BIN_EXE_pm"), &home.tmp);
        cmd.arg("--home").arg(&home.root).args(["board", "prefix", "delete", "zzz"]).current_dir(&home.root).stdout(Stdio::null()).stderr(Stdio::null());
        child = Some(Spawned(cmd.spawn().unwrap()));
        std::thread::sleep(LOCK_HOLD);
        assert!(child.as_mut().unwrap().0.try_wait().unwrap().is_none(), "잠금을 쥔 동안 자식이 끝났다");
        assert_eq!(std::fs::read(&areas).unwrap(), before);
        Ok(())
    })
    .unwrap();
    let spawned = child.as_mut().unwrap();
    let started = Instant::now();
    let code = loop {
        if let Some(status) = spawned.0.try_wait().unwrap() {
            break status.code().unwrap();
        }
        assert!(started.elapsed() < CHILD_LIMIT);
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(code, 0);
    assert!(!std::fs::read_to_string(&areas).unwrap().contains("zzz"));
}

/// `prefix list` 는 `draft` 의 티켓도 센다.
#[test]
fn prefix_list_counts_drafts() {
    let home = home("plistdraft");
    let fm = map(vec![("id", s("T-zzz-001")), ("title", s("t")), ("status", s("open")), ("depends_on", seq(&[]))]);
    common::dump(&home.tickets().join("draft").join("T-zzz-001-t.md"), &fm, "\n# T-zzz-001 — t\n");
    let run = home.pm(&["prefix", "list"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.contains("abc") && run.out.contains("zzz                  1  T-zzz-001"), "{}", run.out);
}

/// 아직 받지 않은 다른 PC 의 티켓이 쓰는 접두는 지우지 않는다.
#[test]
fn a_prefix_used_on_another_pc_is_not_deleted() {
    let home = Home::board_git("pdelother", Some("alice"), true);
    std::fs::write(home.board_root.join("areas.md"), "| repo | prefix |\n|---|---|\n| zrepo | PAY |\n").unwrap();
    home.git(&home.board_root, &["commit", "-qam", "PAY"]);
    home.git(&home.board_root, &["push", "-q"]);
    let other = home.tmp.0.join("other");
    home.git(&home.tmp.0, &["clone", "-q", home.remote().to_str().unwrap(), other.to_str().unwrap()]);
    std::fs::create_dir_all(other.join("tickets/draft")).unwrap();
    std::fs::write(other.join("tickets/draft/T-PAY-001-t.md"), "---\nid: T-PAY-001\ntitle: t\nstatus: draft\n---\n\n본문\n").unwrap();
    for args in [&["add", "-A"][..], &["commit", "-q", "-m", "other"], &["push", "-q"]] {
        home.git(&other, args);
    }
    let run = home.pm(&["prefix", "delete", "PAY"]);
    assert_eq!((run.code, run.out.as_str()), (1, ""), "{run:?}");
    assert!(run.err.contains("prefix PAY 에 티켓 1개"), "{}", run.err);
    assert!(home.git(&home.remote(), &["show", "main:areas.md"]).contains("| PAY |"));
}
