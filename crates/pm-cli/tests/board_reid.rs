//! `reid` — Python `test_board_reid.py` 의 명령 시험(이름 그대로). 문법 시험 둘은 `pm_core::ticket_rules::tests` 에 있다.
//!
//! Python 은 홈 git 상태 읽기를 빈 글로 바꾸고 함수를 직접 부른다. 여기서는 실제 `pm` 을 홈 git(깨끗함)이 있는 임시 홈에서 돌린다.
//! 홈의 `local.conf` 는 `identity.user=me`(Python 픽스처와 같다).

use crate::common;

use common::{load, map, s, seq, Home};
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

const LOCK_HOLD: Duration = Duration::from_millis(800);
const CHILD_LIMIT: Duration = Duration::from_secs(60);

fn board() -> Home {
    let home = Home::inline("reid", Some("me"));
    std::fs::create_dir_all(home.pm_dir().join("wiki/decisions")).unwrap();
    home.git(&home.root, &["init", "-q"]);
    home.git(&home.root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    home
}

fn commit_all(home: &Home) {
    home.git(&home.root, &["add", "-A"]);
    home.git(&home.root, &["commit", "-qm", "seed", "--allow-empty"]);
}

struct Seed<'a> {
    status: &'a str,
    body: &'a str,
    claimed_by: Option<&'a str>,
    depends_on: Option<&'a [&'a str]>,
    blocks: Option<&'a [&'a str]>,
}

const OPEN: Seed<'static> = Seed { status: "open", body: "", claimed_by: None, depends_on: None, blocks: None };

fn seed_with(home: &Home, tid: &str, seed: Seed) -> PathBuf {
    let path = home.tickets().join(seed.status).join(format!("{tid}-slug.md"));
    let mut entries = vec![("id", s(tid)), ("title", s("t")), ("status", s(seed.status)), ("created", s("2026-07-01"))];
    if let Some(owner) = seed.claimed_by {
        entries.push(("claimed_by", s(owner)));
    }
    if let Some(items) = seed.depends_on {
        entries.push(("depends_on", seq(items)));
    }
    if let Some(items) = seed.blocks {
        entries.push(("blocks", seq(items)));
    }
    common::dump(&path, &map(entries), &format!("# {tid} — t\n{}\n", seed.body));
    path
}

fn seed_ticket(home: &Home, tid: &str) -> PathBuf {
    seed_with(home, tid, OPEN)
}

fn seed_status(home: &Home, tid: &str, status: &str) -> PathBuf {
    seed_with(home, tid, Seed { status, ..OPEN })
}

fn seed_wiki(home: &Home, name: &str, text: &str) -> PathBuf {
    home.write(&format!(".project_manager/wiki/decisions/{name}"), text)
}

fn rounds_dir(home: &Home, tid: &str) -> PathBuf {
    home.tickets().join("rounds").join(tid)
}

fn seed_round(home: &Home, tid: &str, name: &str, text: &str) -> PathBuf {
    let path = rounds_dir(home, tid).join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();
    path
}

/// 상태 폴더와 `draft` 의 파일 이름에서 읽은 ID(Python `_ids_on_disk` 와 같이 파일 이름 기준).
fn ids_on_disk(home: &Home) -> Vec<String> {
    let mut found = Vec::new();
    for status in ["open", "claimed", "blocked", "done", "discarded", "draft"] {
        let Ok(entries) = std::fs::read_dir(home.tickets().join(status)) else { continue };
        for entry in entries {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            if let Some(tid) = pm_core::ticket_rules::ticket_id_from_filename(&name) {
                found.push(tid);
            }
        }
    }
    found.sort();
    found
}

fn ids(items: &[&str]) -> Vec<String> {
    let mut found: Vec<String> = items.iter().map(|s| s.to_string()).collect();
    found.sort();
    found
}

fn reid(home: &Home, args: &[&str]) -> common::Run {
    commit_all(home);
    let mut full = vec!["reid"];
    full.extend_from_slice(args);
    home.pm(&full)
}

// ── 번호·접두 바꾸기 ────────────────────────────────────────────────────

#[test]
fn reid_number_change_renames_and_updates_frontmatter() {
    let home = board();
    seed_ticket(&home, "T-0036");
    assert_eq!(reid(&home, &["T-0036", "T-0250"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-0250"]));
    assert_eq!(load(&home.tickets().join("open/T-0250-slug.md")).0.get("id"), Some(&s("T-0250")));
}

#[test]
fn reid_adds_prefix() {
    let home = board();
    seed_ticket(&home, "T-0036");
    assert_eq!(reid(&home, &["T-0036", "T-billing-036", "--user-ack", "billing"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-billing-036"]));
}

#[test]
fn reid_changes_prefix() {
    let home = board();
    seed_ticket(&home, "T-PAY-001");
    assert_eq!(reid(&home, &["T-PAY-001", "T-ACC-001", "--user-ack", "ACC"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-ACC-001"]));
}

#[test]
fn reid_strips_prefix_reverse() {
    let home = board();
    seed_ticket(&home, "T-billing-036");
    assert_eq!(reid(&home, &["T-billing-036", "T-0036"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-0036"]));
}

#[test]
fn reid_accepts_approved_uppercase_prefix() {
    let home = board();
    seed_ticket(&home, "T-0036");
    assert_eq!(reid(&home, &["T-0036", "T-PAY-036", "--user-ack", "PAY"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-PAY-036"]));
}

#[test]
fn reid_existing_prefix_fold_match_is_frictionless_and_canonical() {
    let home = board();
    seed_ticket(&home, "T-PAY-002");
    seed_ticket(&home, "T-0036");
    assert_eq!(reid(&home, &["T-0036", "T-pay-003"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-PAY-002", "T-PAY-003"]));
}

#[test]
fn reid_rejects_new_hyphen_prefix_even_with_user_ack() {
    let home = board();
    seed_ticket(&home, "T-0036");
    let result = reid(&home, &["T-0036", "T-new-label-001", "--user-ack", "new-label"]);
    assert_eq!(result.code, 1);
    assert_eq!(ids_on_disk(&home), ids(&["T-0036"]));
    assert!(result.err.contains("신규 prefix 'new-label' 형식 위반"), "{}", result.err);
}

#[test]
fn reid_reuses_existing_legacy_hyphen_prefix() {
    let home = board();
    seed_ticket(&home, "T-new-label-002");
    seed_ticket(&home, "T-0036");
    assert_eq!(reid(&home, &["T-0036", "T-new-label-001"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-new-label-001", "T-new-label-002"]));
}

#[test]
fn reid_preserves_slug_in_filename() {
    let home = board();
    let path = home.tickets().join("open/T-0036-my-detailed-slug.md");
    common::dump(&path, &map(vec![("id", s("T-0036")), ("title", s("t")), ("status", s("open"))]), "# T-0036 — t\n");
    assert_eq!(reid(&home, &["T-0036", "T-0250"]).code, 0);
    assert!(home.tickets().join("open/T-0250-my-detailed-slug.md").exists() && !path.exists());
}

#[test]
fn reid_numeric_ending_slug_preserves_slug_on_rename() {
    let home = board();
    let path = home.tickets().join("open/T-0036-fix-123.md");
    common::dump(&path, &map(vec![("id", s("T-0036")), ("title", s("t")), ("status", s("open"))]), "# T-0036 — t\nrefs [[T-0036]]\n");
    let wiki = seed_wiki(&home, "0001-x.md", "see [[T-0036]]\n");
    assert_eq!(reid(&home, &["T-0036", "T-0250"]).code, 0);
    let renamed = home.tickets().join("open/T-0250-fix-123.md");
    assert!(renamed.exists() && !path.exists());
    let (fm, body) = load(&renamed);
    assert_eq!(fm.get("id"), Some(&s("T-0250")));
    assert!(body.contains("[[T-0250]]") && !body.contains("T-0036"), "{body}");
    assert_eq!(std::fs::read_to_string(wiki).unwrap(), "see [[T-0250]]\n");
}

#[test]
fn reid_ticket_in_done_status() {
    let home = board();
    seed_status(&home, "T-0036", "done");
    assert_eq!(reid(&home, &["T-0036", "T-0250"]).code, 0);
    assert!(home.tickets().join("done/T-0250-slug.md").exists());
}

#[test]
fn reid_ticket_in_drafts() {
    let home = board();
    let draft = seed_status(&home, "T-0036", "draft");
    assert_eq!(reid(&home, &["T-0036", "T-0250"]).code, 0);
    assert!(home.tickets().join("draft/T-0250-slug.md").exists() && !draft.exists());
}

// ── 참조 고쳐 쓰기 ──────────────────────────────────────────────────────

#[test]
fn reid_rewrites_depends_on_and_blocks_in_other_ticket() {
    let home = board();
    seed_ticket(&home, "T-0036");
    let other = seed_with(&home, "T-0040", Seed { depends_on: Some(&["T-0036"]), blocks: Some(&["T-0036"]), ..OPEN });
    assert_eq!(reid(&home, &["T-0036", "T-0250"]).code, 0);
    let (fm, _) = load(&other);
    assert_eq!((fm.get("depends_on"), fm.get("blocks")), (Some(&seq(&["T-0250"])), Some(&seq(&["T-0250"]))));
}

#[test]
fn reid_rewrites_wikilink_and_inline_in_wiki() {
    let home = board();
    seed_ticket(&home, "T-0036");
    let wiki = seed_wiki(&home, "0001-x.md", "see [[T-0036]] and bare T-0036 here\n");
    assert_eq!(reid(&home, &["T-0036", "T-0250"]).code, 0);
    assert_eq!(std::fs::read_to_string(wiki).unwrap(), "see [[T-0250]] and bare T-0250 here\n");
}

#[test]
fn reid_rewrites_reference_in_body_of_other_ticket() {
    let home = board();
    seed_ticket(&home, "T-0036");
    let other = seed_with(&home, "T-0041", Seed { body: "이 작업은 [[T-0036]] 뒤에 온다·(T-0036) 참고", ..OPEN });
    assert_eq!(reid(&home, &["T-0036", "T-0250"]).code, 0);
    let (_, body) = load(&other);
    assert!(body.contains("[[T-0250]]") && body.contains("(T-0250)") && !body.contains("T-0036"), "{body}");
}

#[test]
fn reid_boundary_no_false_substitution() {
    let home = board();
    seed_ticket(&home, "T-0036");
    let wiki = seed_wiki(&home, "0002-boundary.md", "hit [[T-0036]] T-0036 ; skip T-00361 T-0036abc fooT-0036 T-0036-2 T-0036_x\n");
    assert_eq!(reid(&home, &["T-0036", "T-0250"]).code, 0);
    assert_eq!(std::fs::read_to_string(wiki).unwrap(), "hit [[T-0250]] T-0250 ; skip T-00361 T-0036abc fooT-0036 T-0036-2 T-0036_x\n");
}

// ── 거절 ────────────────────────────────────────────────────────────────

#[test]
fn reid_same_old_new_rejected() {
    let home = board();
    seed_ticket(&home, "T-0036");
    let result = reid(&home, &["T-0036", "T-0036"]);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("같다"));
    assert_eq!(ids_on_disk(&home), ids(&["T-0036"]));
}

#[test]
fn reid_invalid_new_id_format_rejected() {
    let home = board();
    seed_ticket(&home, "T-0036");
    let result = reid(&home, &["T-0036", "not-an-id"]);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("형식 위반"));
    assert_eq!(ids_on_disk(&home), ids(&["T-0036"]));
}

#[test]
fn reid_invalid_new_id_checked_before_old_lookup() {
    let home = board();
    let result = reid(&home, &["T-9999", "bad"]);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("형식 위반"));
}

#[test]
fn reid_invalid_old_id_format_rejected() {
    for malformed in ["T-*", "T-00?6", "T-[0-9]*", "T-0036-*", "not-an-id", "T-"] {
        let home = board();
        seed_ticket(&home, "T-0036");
        let result = reid(&home, &[malformed, "T-0250"]);
        assert_eq!(result.code, 1, "{malformed}");
        assert!(result.err.contains("OLD-ID"), "{malformed}: {}", result.err);
        assert_eq!(ids_on_disk(&home), ids(&["T-0036"]));
    }
}

#[test]
fn reid_glob_old_id_does_not_silently_match_existing() {
    let home = board();
    seed_ticket(&home, "T-0036");
    assert_eq!(reid(&home, &["T-*", "T-0250"]).code, 1);
    assert_eq!(ids_on_disk(&home), ids(&["T-0036"]));
}

#[test]
fn reid_glob_matches_numeric_prefix_ticket_but_canonical_mismatch_aborts() {
    let home = board();
    seed_ticket(&home, "T-0036-001");
    let result = reid(&home, &["T-0036", "T-0250"]);
    assert_eq!(result.code, 2);
    assert!(result.err.contains("찾을 수 없다"), "{}", result.err);
    assert_eq!(ids_on_disk(&home), ids(&["T-0036-001"]));
}

#[test]
fn reid_legacy_and_numeric_prefix_coexist_targets_exact_canonical() {
    let home = board();
    seed_ticket(&home, "T-0036");
    seed_ticket(&home, "T-0036-001");
    assert_eq!(reid(&home, &["T-0036", "T-0250"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-0250", "T-0036-001"]));
    assert!(home.tickets().join("open/T-0250-slug.md").exists() && home.tickets().join("open/T-0036-001-slug.md").exists());
}

#[test]
fn reid_old_not_found_aborts() {
    let home = board();
    seed_ticket(&home, "T-0036");
    let result = reid(&home, &["T-9999", "T-0250"]);
    assert_eq!(result.code, 2);
    assert!(result.err.contains("찾을 수 없다"));
    assert_eq!(ids_on_disk(&home), ids(&["T-0036"]));
}

#[test]
fn reid_collision_with_existing_aborts() {
    let home = board();
    seed_ticket(&home, "T-0001");
    seed_ticket(&home, "T-0002");
    let result = reid(&home, &["T-0001", "T-0002"]);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("collision"));
    assert_eq!(ids_on_disk(&home), ids(&["T-0001", "T-0002"]));
}

#[test]
fn reid_collision_normalizes_zero_pad_width() {
    let home = board();
    seed_ticket(&home, "T-0002");
    seed_ticket(&home, "T-foo-005");
    let result = reid(&home, &["T-foo-005", "T-002"]);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("collision"));
    assert_eq!(ids_on_disk(&home), ids(&["T-0002", "T-foo-005"]));
}

#[test]
fn reid_collision_with_draft_ticket_aborts() {
    let home = board();
    seed_status(&home, "T-0250", "draft");
    seed_ticket(&home, "T-0036");
    let result = reid(&home, &["T-0036", "T-0250"]);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("collision"));
    assert_eq!(ids_on_disk(&home), ids(&["T-0036", "T-0250"]));
}

// ── claim 소유 ──────────────────────────────────────────────────────────

#[test]
fn reid_other_session_claim_aborts() {
    let home = board();
    seed_with(&home, "T-0036", Seed { status: "claimed", claimed_by: Some("alice/other_1"), ..OPEN });
    let result = reid(&home, &["T-0036", "T-0250", "--task", "mine"]);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("claim 중") && result.err.contains("단일세션"), "{}", result.err);
    assert_eq!(ids_on_disk(&home), ids(&["T-0036"]));
}

#[test]
fn reid_own_session_claim_allowed() {
    let home = board();
    seed_with(&home, "T-0036", Seed { status: "claimed", claimed_by: Some("me/proj-task"), ..OPEN });
    let result = reid(&home, &["T-0036", "T-0250", "--task", "proj-task"]);
    assert_eq!(result.code, 0, "{}", result.err);
    let (fm, _) = load(&home.tickets().join("claimed/T-0250-slug.md"));
    assert_eq!((fm.get("id"), fm.get("claimed_by")), (Some(&s("T-0250")), Some(&s("me/proj-task"))));
}

#[test]
fn reid_claimed_without_session_aborts() {
    let home = board();
    seed_with(&home, "T-0036", Seed { status: "claimed", claimed_by: Some("alice/other_1"), ..OPEN });
    let result = reid(&home, &["T-0036", "T-0250"]);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("claim 중"));
    assert_eq!(ids_on_disk(&home), ids(&["T-0036"]));
}

#[test]
fn reid_open_ticket_needs_no_session() {
    let home = board();
    seed_ticket(&home, "T-0036");
    assert_eq!(reid(&home, &["T-0036", "T-0250"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-0250"]));
}

// ── dry-run·재실행·홈 git·board git ─────────────────────────────────────

#[test]
fn reid_dry_run_no_write() {
    let home = board();
    seed_ticket(&home, "T-0036");
    seed_wiki(&home, "0001-x.md", "ref [[T-0036]]\n");
    let result = reid(&home, &["T-0036", "T-0250", "--dry-run"]);
    assert_eq!(result.code, 0);
    assert!(result.out.contains("[dry-run]") && result.out.contains("reid") && result.out.contains("T-0036 → T-0250"), "{}", result.out);
    assert_eq!(ids_on_disk(&home), ids(&["T-0036"]));
}

#[test]
fn reid_dry_run_reports_scale() {
    let home = board();
    seed_ticket(&home, "T-0036");
    seed_wiki(&home, "0001-x.md", "ref [[T-0036]] and T-0036\n");
    let result = reid(&home, &["T-0036", "T-0250", "--dry-run"]);
    assert_eq!(result.code, 0);
    assert!(result.out.contains("refs") && result.out.contains("파일명 rename"), "{}", result.out);
}

#[test]
fn reid_second_identical_run_is_noop() {
    let home = board();
    seed_ticket(&home, "T-0036");
    let wiki = seed_wiki(&home, "0001-x.md", "ref [[T-0036]]\n");
    assert_eq!(reid(&home, &["T-0036", "T-0250"]).code, 0);
    let after_first = std::fs::read_to_string(&wiki).unwrap();
    let again = reid(&home, &["T-0036", "T-0250"]);
    assert_eq!(again.code, 2);
    assert!(again.err.contains("찾을 수 없다"));
    assert_eq!(ids_on_disk(&home), ids(&["T-0250"]));
    assert_eq!(std::fs::read_to_string(&wiki).unwrap(), after_first);
}

#[test]
fn reid_home_git_dirty_does_not_block_dry_run() {
    let home = board();
    seed_ticket(&home, "T-0036");
    let result = home.pm(&["reid", "T-0036", "T-0250", "--dry-run"]);
    assert_eq!(result.code, 0);
    assert!(result.out.contains("[dry-run]"));
}

/// Python 은 board git 함수를 바꿔 끼운다. 여기서는 실제 board git 홈에서 커밋 글과 범위를 본다.
#[test]
fn reid_board_git_commit_when_separated() {
    let home = Home::board_git("reid-bg", Some("me"), false);
    let ticket = seed_ticket(&home, "T-0036");
    let result = home.pm(&["reid", "T-0036", "T-0250"]);
    assert_eq!(result.code, 0, "{}", result.err);
    let shown = home.git(&home.board_root, &["show", "--no-renames", "--name-only", "--format=%s", "HEAD"]);
    let mut lines = shown.lines();
    assert_eq!(lines.next(), Some("reid T-0036 → T-0250"));
    let files: Vec<&str> = lines.filter(|l| !l.is_empty()).collect();
    let old = format!("tickets/open/{}", ticket.file_name().unwrap().to_string_lossy());
    assert!(files.contains(&old.as_str()) && files.contains(&"tickets/open/T-0250-slug.md"), "{files:?}");
}

struct Spawned(Child);

impl Drop for Spawned {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn(home: &Home, args: &[&str]) -> Spawned {
    let mut cmd = common::hermetic(env!("CARGO_BIN_EXE_pm"), &home.tmp);
    cmd.arg("--home").arg(&home.root).arg("board").args(args).current_dir(&home.root).stdout(Stdio::null()).stderr(Stdio::null());
    Spawned(cmd.spawn().unwrap())
}

fn wait(spawned: &mut Spawned) -> i32 {
    let started = Instant::now();
    loop {
        if let Some(status) = spawned.0.try_wait().unwrap() {
            return status.code().unwrap();
        }
        assert!(started.elapsed() < CHILD_LIMIT, "자식 pm 이 끝나지 않았다");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Python 은 잠금 함수를 엿본다. 여기서는 시험이 잠금을 쥔 동안 이름이 바뀌지 않고, 놓은 뒤 바뀐다.
#[test]
fn reid_mutation_runs_under_single_board_lock() {
    let home = board();
    seed_ticket(&home, "T-0036");
    commit_all(&home);
    let mut child = None;
    pm_infra::fs::board_lock(&home.engine_home(), || {
        child = Some(spawn(&home, &["reid", "T-0036", "T-0250"]));
        std::thread::sleep(LOCK_HOLD);
        assert!(child.as_mut().unwrap().0.try_wait().unwrap().is_none());
        assert_eq!(ids_on_disk(&home), ids(&["T-0036"]));
        Ok(())
    })
    .unwrap();
    assert_eq!(wait(child.as_mut().unwrap()), 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-0250"]));
}

#[test]
fn reid_dry_run_takes_no_lock() {
    let home = board();
    seed_ticket(&home, "T-0036");
    commit_all(&home);
    let mut code = None;
    pm_infra::fs::board_lock(&home.engine_home(), || {
        let mut child = spawn(&home, &["reid", "T-0036", "T-0250", "--dry-run"]);
        code = Some(wait(&mut child));
        Ok(())
    })
    .unwrap();
    assert_eq!(code, Some(0));
    assert_eq!(ids_on_disk(&home), ids(&["T-0036"]));
}

/// Python 은 해석기가 `cmd_reid` 를 고르는지 본다. Rust 는 해석 값과, 그 값으로 실제 dry-run 이 도는지 본다.
#[test]
fn cli_reid_dispatches_to_cmd_reid() {
    let argv: Vec<std::ffi::OsString> =
        ["pm", "board", "reid", "T-0036", "T-billing-036", "--user-ack", "billing", "--dry-run"].iter().map(Into::into).collect();
    let parsed = pm_cli::cli::parse(argv).unwrap();
    match parsed.command {
        pm_cli::cli::PmCommand::Board(command) => assert_eq!(command.name(), "reid"),
        _ => panic!("board 명령이 아니다"),
    }
    let home = board();
    seed_ticket(&home, "T-0036");
    let result = reid(&home, &["T-0036", "T-billing-036", "--user-ack", "billing", "--dry-run"]);
    assert_eq!(result.code, 0, "{}", result.err);
    assert!(result.out.contains("T-0036 → T-billing-036"), "{}", result.out);
}

// ── 라운드 폴더 ─────────────────────────────────────────────────────────

#[test]
fn reid_moves_the_rounds_directory_with_the_ticket() {
    let home = board();
    seed_ticket(&home, "T-0036");
    seed_round(&home, "T-0036", "01-developer.md", "## 구현 보충 (developer · 2026-01-02)\n\n산출 본문.\n");
    seed_round(&home, "T-0036", "02-code-reviewer.md", "## 리뷰 (code-reviewer · 2026-01-02)\n\n리뷰 본문.\n");
    assert_eq!(reid(&home, &["T-0036", "T-0250"]).code, 0);
    assert!(!rounds_dir(&home, "T-0036").exists(), "옛 ID 자리에 라운드가 남음");
    let mut names: Vec<String> =
        std::fs::read_dir(rounds_dir(&home, "T-0250")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    assert_eq!(names, ["01-developer.md", "02-code-reviewer.md"]);
    assert!(std::fs::read_to_string(rounds_dir(&home, "T-0250").join("01-developer.md")).unwrap().contains("산출 본문."));
}

#[test]
fn reid_rewrites_ticket_references_inside_round_bodies() {
    let home = board();
    seed_ticket(&home, "T-0036");
    seed_round(&home, "T-0036", "01-developer.md", "## 구현 보충 (developer · 2026-01-02)\n\n[[T-0036]] 의 후속이고 T-0036 을 참조한다. T-00361 은 건드리지 않는다.\n");
    assert_eq!(reid(&home, &["T-0036", "T-0250"]).code, 0);
    let text = std::fs::read_to_string(rounds_dir(&home, "T-0250").join("01-developer.md")).unwrap();
    assert!(text.contains("[[T-0250]]") && text.contains("T-0250 을 참조한다"), "{text}");
    assert!(!text.replace("T-00361", "").contains("T-0036") && text.contains("T-00361"), "{text}");
}

#[test]
fn reid_aborts_when_the_target_rounds_directory_is_occupied() {
    let home = board();
    seed_ticket(&home, "T-0036");
    seed_round(&home, "T-0036", "01-developer.md", "## 구현 보충 (developer · 2026-01-02)\n\nA\n");
    seed_round(&home, "T-0250", "01-developer.md", "## 구현 보충 (developer · 2026-01-02)\n\nB\n");
    let result = reid(&home, &["T-0036", "T-0250"]);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("중단"));
    assert_eq!(ids_on_disk(&home), ids(&["T-0036"]));
    assert!(std::fs::read_to_string(rounds_dir(&home, "T-0036").join("01-developer.md")).unwrap().contains("A\n"));
    assert!(std::fs::read_to_string(rounds_dir(&home, "T-0250").join("01-developer.md")).unwrap().contains("B\n"));
}

#[test]
fn reid_without_rounds_is_unaffected() {
    let home = board();
    seed_ticket(&home, "T-0036");
    assert_eq!(reid(&home, &["T-0036", "T-0250"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-0250"]));
    assert!(!rounds_dir(&home, "T-0250").exists());
}

const PM_STATE: &str = ".project_manager/wiki/pm_state.md";

/// 원격이 있는 홈. `pm_state.md` 는 git 이 무시한다.
fn shared_board() -> Home {
    let home = board();
    seed_ticket(&home, "T-0050");
    home.write(".gitignore", "pm_state.md\nwiki/board.md\n.project_manager/.local/\nlocal.conf\n");
    home.write(PM_STATE, "T-0050 을 하는 중\n");
    home.with_home_remote();
    home
}

/// 올리는 동안 다른 세션이 저장한 글은 남는다(push 훅이 그 세션이다).
#[cfg(unix)]
#[test]
fn text_saved_in_an_ignored_document_during_the_push_stays() {
    let home = shared_board();
    let state = home.root.join(PM_STATE);
    common::fake_exec::write_executable(&home.root.join(".git/hooks/pre-push"), &format!("#!/bin/sh\necho '나중 줄 T-0050' >> '{}'\n", state.display()));
    let run = home.pm(&["reid", "T-0050", "T-0060"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(std::fs::read_to_string(&state).unwrap(), "T-0060 을 하는 중\n나중 줄 T-0060\n");
    // 올리지 못하면 그대로다.
    common::fake_exec::write_executable(&home.root.join(".git/hooks/pre-push"), "#!/bin/sh\nexit 1\n");
    assert_eq!(home.pm(&["reid", "T-0060", "T-0070"]).code, 1);
    assert_eq!(std::fs::read_to_string(&state).unwrap(), "T-0060 을 하는 중\n나중 줄 T-0060\n");
}

/// 원격이 앞서 다시 짜도 같은 경고는 한 번이다.
#[test]
fn a_replanned_renumber_warns_once() {
    let home = shared_board();
    let bad = home.root.join(".project_manager/wiki/bad.md");
    std::fs::write(&bad, b"\xff\xfe T-0050").unwrap();
    home.share(&bad);
    let other = home.tmp.0.join("other");
    home.git(&home.tmp.0, &["clone", "-q", home.tmp.0.join("home-remote.git").to_str().unwrap(), other.to_str().unwrap()]);
    std::fs::write(other.join("note.md"), "다른 PC\n").unwrap();
    for args in [&["add", "-A"][..], &["commit", "-q", "-m", "other"], &["push", "-q"]] {
        home.git(&other, args);
    }
    let run = home.pm(&["reid", "T-0050", "T-0060"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(run.err.matches("rewrite skip bad.md").count(), 1, "{}", run.err);
    assert!(home.root.join("note.md").is_file());
}
