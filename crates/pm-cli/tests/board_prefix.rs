//! 접두 명령 — `prefix list/rename/strip/merge/delete`·`reid` (Python `test_board_prefix_relabel.py`·`test_board_reid.py`·
//! `test_board_prefix_delete.py` 의 사용자에게 보이는 동작 몫과 설계 9장의 다른 동작).

mod common;

use common::{load, map, s, seq, Home};
use pm_pycompat::pyyaml::Value;
use std::path::Path;
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

const TASK: &str = "t1";
const LOCK_HOLD: Duration = Duration::from_millis(800);
const CHILD_LIMIT: Duration = Duration::from_secs(60);

/// 홈 git 이 있는 인라인 홈(고쳐 쓰기는 홈 git 상태를 읽는다) — 티켓 셋: `T-abc-001`·`T-abc-002`(open), `T-0001`(done).
fn home(tag: &str) -> Home {
    let home = Home::inline(tag, Some("alice"));
    ticket(&home, "T-abc-001", "open", "2026-01-02", None);
    ticket(&home, "T-abc-002", "open", "2026-01-01", None);
    ticket(&home, "T-0001", "done", "2026-01-03", None);
    home.write(".project_manager/wiki/log/note.md", "참조 T-abc-001, [[T-abc-002]], T-abc-0010 은 다른 ID\n");
    home.git(&home.root, &["init", "-q", "-b", "main"]);
    home.git(&home.root, &["add", "-A"]);
    home.git(&home.root, &["commit", "-qm", "init"]);
    home
}

fn ticket(home: &Home, tid: &str, status: &str, created: &str, claimed_by: Option<&str>) {
    let fm = map(vec![
        ("id", s(tid)),
        ("title", s("t")),
        ("status", s(status)),
        ("created", s(created)),
        ("claimed_by", claimed_by.map_or(Value::Null, s)),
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

/// `prefix list` — 접두별 티켓 수(없음 포함)와 등록 여부.
#[test]
fn prefix_list_counts_namespaces() {
    let home = home("plist");
    let run = home.pm(&["prefix", "list"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.contains("abc") && run.out.contains("none"), "{}", run.out);
}

/// 새 라벨 rename 은 같은 값의 `--user-ack` 가 없으면 거절하고 아무것도 쓰지 않는다.
#[test]
fn rename_to_new_label_needs_matching_ack() {
    let home = home("pack");
    for args in [&["prefix", "rename", "abc", "xyz"][..], &["prefix", "rename", "abc", "xyz", "--user-ack", "XYZW"]] {
        let run = home.pm(args);
        assert_eq!(run.code, 1, "{args:?}: {}", run.out);
    }
    assert_eq!(names(&home.tickets().join("open")), ["T-abc-001-t.md", "T-abc-002-t.md"]);
    assert_eq!(home.git(&home.root, &["status", "--porcelain"]), "");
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

/// 승인한 rename — 파일 이름·머리말 id·본문 참조를 바꾸되 경계 밖 ID(`T-abc-0010`)는 두고, 번호는 그대로다.
#[test]
fn rename_rewrites_ids_names_and_refs() {
    let home = home("pren");
    let run = home.pm(&["prefix", "rename", "abc", "xyz", "--user-ack", "xyz"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.contains("prefix rename abc → xyz — 2 ID 변경 ·") && run.out.contains("적용 완료."), "{}", run.out);
    assert_eq!(names(&home.tickets().join("open")), ["T-xyz-001-t.md", "T-xyz-002-t.md"]);
    assert_eq!(load(&home.at("T-xyz-001", "open")).0.get("id"), Some(&s("T-xyz-001")));
    assert_eq!(note(&home), "참조 T-xyz-001, [[T-xyz-002]], T-abc-0010 은 다른 ID\n");
}

/// `strip` 은 접두 없는 번호로 옮긴다 — 접두 없는 네임스페이스와 번호가 겹치면 충돌 거절(쓰기 0).
#[test]
fn strip_collision_is_refused() {
    let home = home("pstrip");
    let run = home.pm(&["prefix", "strip", "abc"]);
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with("[중단] rename 충돌 — none 네임스페이스에 번호가 겹친다(T-0001)."), "{}", run.err);
    assert_eq!(names(&home.tickets().join("open")), ["T-abc-001-t.md", "T-abc-002-t.md"]);
}

/// merge 는 created 순으로 대상 네임스페이스 끝에 번호를 잇는다(`--into none` 은 등록 승인 불요).
#[test]
fn merge_appends_in_created_order() {
    let home = home("pmerge");
    let run = home.pm(&["prefix", "merge", "abc", "--into", "none"]);
    assert_eq!(run.code, 0, "{}", run.err);
    // T-abc-002 가 먼저 만들어졌다 → T-0002, T-abc-001 → T-0003.
    assert_eq!(names(&home.tickets().join("open")), ["T-0002-t.md", "T-0003-t.md"]);
    assert_eq!(load(&home.at("T-0002", "open")).0.get("id"), Some(&s("T-0002")));
    assert_eq!(note(&home), "참조 T-0003, [[T-0002]], T-abc-0010 은 다른 ID\n");
}

/// 자기 자신으로의 merge 는 대소문자를 가리지 않고 거절한다.
#[test]
fn merge_into_self_is_refused() {
    let home = home("pself");
    let run = home.pm(&["prefix", "merge", "abc", "--into", "ABC"]);
    assert_eq!(run.code, 1);
    assert!(run.err.contains("자기 자신에 merge 불가(대소문자 무관)"), "{}", run.err);
}

/// `reid` — 한 티켓의 ID 를 바꾸고 참조를 고친다. 남의 claim·같은 값은 거절(1), 없는 OLD 는 2.
#[test]
fn reid_moves_one_ticket_and_refuses_bad_inputs() {
    let home = home("preid");
    ticket(&home, "T-0005", "claimed", "2026-01-04", Some("bob/other"));
    home.git(&home.root, &["add", "-A"]);
    home.git(&home.root, &["commit", "-qm", "claimed"]);
    let claimed = home.pm(&["reid", "T-0005", "T-0006", "--task", TASK]);
    assert_eq!(claimed.code, 1);
    assert!(claimed.err.contains("은 `bob/other` 가 claim 중"), "{}", claimed.err);
    let same = home.pm(&["reid", "T-0001", "T-0001"]);
    assert_eq!((same.code, same.err.as_str()), (1, "[중단] OLD 와 NEW 가 같다(T-0001) — 변경 없음.\n"));
    let missing = home.pm(&["reid", "T-0099", "T-0100"]);
    assert_eq!(missing.code, 2);
    assert!(missing.err.contains("OLD 티켓 T-0099 을 찾을 수 없다"), "{}", missing.err);
    let run = home.pm(&["reid", "T-abc-001", "T-0007"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(names(&home.tickets().join("open")), ["T-0007-t.md", "T-abc-002-t.md"]);
    assert_eq!(note(&home), "참조 T-0007, [[T-abc-002]], T-abc-0010 은 다른 ID\n");
}

/// `delete` — 티켓 있는 접두와 none 은 거절, 빈 접두는 등록 셀만 비운다(dry-run 은 쓰기 0).
#[test]
fn delete_clears_only_empty_registered_prefix() {
    let home = home("pdel");
    let areas = home.pm_dir().join("areas.md");
    std::fs::write(&areas, "| repo | prefix |\n|---|---|\n| zrepo | zzz |\n").unwrap();
    let full = home.pm(&["prefix", "delete", "abc"]);
    assert_eq!(full.code, 1);
    assert!(full.err.starts_with("[중단] prefix abc 에 티켓 2개"), "{}", full.err);
    let none = home.pm(&["prefix", "delete", "none"]);
    assert_eq!(none.code, 1);
    let dry = home.pm(&["prefix", "delete", "zzz", "--dry-run"]);
    assert_eq!(dry.code, 0, "{}", dry.err);
    assert!(std::fs::read_to_string(&areas).unwrap().contains("zzz"));
    let run = home.pm(&["prefix", "delete", "zzz"]);
    assert_eq!((run.code, run.out.as_str()), (0, "prefix zzz — 0 티켓·areas 등록 셀 1행 비움(행·repo 등록 보존·무손실).\n"));
    let text = std::fs::read_to_string(&areas).unwrap();
    assert!(text.contains("zrepo") && !text.contains("zzz"), "{text}");
}

/// 다른 동작 10 — 홈이 git 저장소가 아니면 고쳐 쓰기는 쓰기 전에 엔진 오류로 끝난다.
#[test]
fn relabel_without_home_git_fails_before_write() {
    let home = Home::inline("pnogit", Some("alice"));
    ticket(&home, "T-abc-001", "open", "2026-01-01", None);
    let run = home.pm(&["prefix", "merge", "abc", "--into", "none"]);
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with("[엔진 오류]"), "{}", run.err);
    assert_eq!(names(&home.tickets().join("open")), ["T-abc-001-t.md"]);
}

/// board git 홈의 merge 는 옛·새 경로를 커밋하되 올리지 않는다(Python `_board_git_stage_and_commit` 만, 다음 동기가 올린다).
#[test]
fn rename_on_board_git_commits_touched_paths() {
    let home = Home::board_git("pboard", Some("alice"), true);
    ticket(&home, "T-abc-001", "open", "2026-01-01", None);
    home.git(&home.board_root, &["add", "-A"]);
    home.git(&home.board_root, &["commit", "-qm", "seed"]);
    home.git(&home.board_root, &["push", "-q"]);
    home.git(&home.root, &["init", "-q", "-b", "main"]);
    let run = home.pm(&["prefix", "merge", "abc", "--into", "none"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.contains("board-git 백업 rev"), "{}", run.out);
    let pushed = home.git(&home.remote(), &["rev-parse", "refs/heads/main"]);
    let files = home.git(&home.board_root, &["show", "--no-renames", "--name-only", "--format=", "HEAD"]);
    assert!(files.contains("tickets/open/T-0001-t.md") && files.contains("tickets/open/T-abc-001-t.md"), "{files}");
    assert_eq!(home.git(&home.board_root, &["rev-parse", "HEAD~1"]), pushed);
}

struct Spawned(Child);

impl Drop for Spawned {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// 이동·고쳐 쓰기는 board 잠금 안이다 — 시험이 잠금을 쥔 동안 merge 는 파일을 옮기거나 고치지 못한다.
#[test]
fn relabel_writes_inside_board_lock() {
    let home = home("plock");
    let before = note(&home);
    let engine = home.engine_home();
    let mut child = None;
    pm_infra::fs::board_lock(&engine, || {
        let mut cmd = common::hermetic(env!("CARGO_BIN_EXE_pm"), &home.tmp);
        cmd.arg("--home").arg(&home.root).args(["board", "prefix", "merge", "abc", "--into", "none"]);
        cmd.current_dir(&home.root).stdout(Stdio::null()).stderr(Stdio::null());
        child = Some(Spawned(cmd.spawn().unwrap()));
        std::thread::sleep(LOCK_HOLD);
        assert!(child.as_mut().unwrap().0.try_wait().unwrap().is_none(), "잠금을 쥔 동안 자식이 끝났다");
        assert_eq!(note(&home), before);
        assert_eq!(names(&home.tickets().join("open")), ["T-abc-001-t.md", "T-abc-002-t.md"]);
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
    assert_eq!(names(&home.tickets().join("open")), ["T-0002-t.md", "T-0003-t.md"]);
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

/// `prefix list` 는 `.drafts` 의 티켓을 세지 않는다(설계 표 13-1, Python `_scan_prefix_tickets` 의 상태 폴더만).
#[test]
fn prefix_list_skips_drafts() {
    let home = home("plistdraft");
    let fm = map(vec![("id", s("T-zzz-001")), ("title", s("t")), ("status", s("open")), ("depends_on", seq(&[]))]);
    common::dump(&home.tickets().join(".drafts").join("T-zzz-001-t.md"), &fm, "\n# T-zzz-001 — t\n");
    let run = home.pm(&["prefix", "list"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.contains("abc") && !run.out.contains("zzz"), "{}", run.out);
}
