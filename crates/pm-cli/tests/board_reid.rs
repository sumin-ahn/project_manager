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
    if args.contains(&"--dry-run") { home.pm(&full) } else { common::preview_then(|args| home.pm(args), &full) }
}

// ── 번호·접두 바꾸기 ────────────────────────────────────────────────────

#[test]
fn reid_number_change_renames_and_updates_frontmatter() {
    let home = board();
    seed_ticket(&home, "T-0036");
    assert_eq!(reid(&home, &["T-0036=T-0250"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-0250"]));
    assert_eq!(load(&home.tickets().join("open/T-0250-slug.md")).0.get("id"), Some(&s("T-0250")));
}

#[test]
fn reid_adds_prefix() {
    let home = board();
    seed_ticket(&home, "T-0036");
    assert_eq!(reid(&home, &["T-0036=T-billing-036", "--user-ack", "billing"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-billing-036"]));
}

#[test]
fn reid_changes_prefix() {
    let home = board();
    seed_ticket(&home, "T-PAY-001");
    assert_eq!(reid(&home, &["T-PAY-001=T-ACC-001", "--user-ack", "ACC"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-ACC-001"]));
}

#[test]
fn reid_strips_prefix_reverse() {
    let home = board();
    seed_ticket(&home, "T-billing-036");
    assert_eq!(reid(&home, &["T-billing-036=T-0036"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-0036"]));
}

#[test]
fn reid_accepts_approved_uppercase_prefix() {
    let home = board();
    seed_ticket(&home, "T-0036");
    assert_eq!(reid(&home, &["T-0036=T-PAY-036", "--user-ack", "PAY"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-PAY-036"]));
}

#[test]
fn reid_existing_prefix_fold_match_is_frictionless_and_canonical() {
    let home = board();
    seed_ticket(&home, "T-PAY-002");
    seed_ticket(&home, "T-0036");
    assert_eq!(reid(&home, &["T-0036=T-pay-003"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-PAY-002", "T-PAY-003"]));
}

#[test]
fn reid_rejects_new_hyphen_prefix_even_with_user_ack() {
    let home = board();
    seed_ticket(&home, "T-0036");
    let result = reid(&home, &["T-0036=T-new-label-001", "--user-ack", "new-label"]);
    assert_eq!(result.code, 1);
    assert_eq!(ids_on_disk(&home), ids(&["T-0036"]));
    assert!(result.err.contains("신규 프리픽스로 쓸 수 없다: 'new-label'"), "{}", result.err);
}

#[test]
fn reid_reuses_existing_legacy_hyphen_prefix() {
    let home = board();
    seed_ticket(&home, "T-new-label-002");
    seed_ticket(&home, "T-0036");
    assert_eq!(reid(&home, &["T-0036=T-new-label-001"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-new-label-001", "T-new-label-002"]));
}

#[test]
fn reid_preserves_slug_in_filename() {
    let home = board();
    let path = home.tickets().join("open/T-0036-my-detailed-slug.md");
    common::dump(&path, &map(vec![("id", s("T-0036")), ("title", s("t")), ("status", s("open"))]), "# T-0036 — t\n");
    assert_eq!(reid(&home, &["T-0036=T-0250"]).code, 0);
    assert!(home.tickets().join("open/T-0250-my-detailed-slug.md").exists() && !path.exists());
}

#[test]
fn reid_numeric_ending_slug_preserves_slug_on_rename() {
    let home = board();
    let path = home.tickets().join("open/T-0036-fix-123.md");
    common::dump(&path, &map(vec![("id", s("T-0036")), ("title", s("t")), ("status", s("open"))]), "# T-0036 — t\nrefs [[T-0036]]\n");
    let wiki = seed_wiki(&home, "0001-x.md", "see [[T-0036]]\n");
    assert_eq!(reid(&home, &["T-0036=T-0250"]).code, 0);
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
    assert_eq!(reid(&home, &["T-0036=T-0250"]).code, 0);
    assert!(home.tickets().join("done/T-0250-slug.md").exists());
}

#[test]
fn reid_ticket_in_drafts() {
    let home = board();
    let draft = seed_status(&home, "T-0036", "draft");
    assert_eq!(reid(&home, &["T-0036=T-0250"]).code, 0);
    assert!(home.tickets().join("draft/T-0250-slug.md").exists() && !draft.exists());
}

// ── 참조 고쳐 쓰기 ──────────────────────────────────────────────────────

#[test]
fn reid_rewrites_depends_on_and_blocks_in_other_ticket() {
    let home = board();
    seed_ticket(&home, "T-0036");
    let other = seed_with(&home, "T-0040", Seed { depends_on: Some(&["T-0036"]), blocks: Some(&["T-0036"]), ..OPEN });
    assert_eq!(reid(&home, &["T-0036=T-0250"]).code, 0);
    let (fm, _) = load(&other);
    assert_eq!((fm.get("depends_on"), fm.get("blocks")), (Some(&seq(&["T-0250"])), Some(&seq(&["T-0250"]))));
}

#[test]
fn reid_rewrites_wikilink_and_inline_in_wiki() {
    let home = board();
    seed_ticket(&home, "T-0036");
    let wiki = seed_wiki(&home, "0001-x.md", "see [[T-0036]] and bare T-0036 here\n");
    assert_eq!(reid(&home, &["T-0036=T-0250"]).code, 0);
    assert_eq!(std::fs::read_to_string(wiki).unwrap(), "see [[T-0250]] and bare T-0250 here\n");
}

#[test]
fn reid_rewrites_reference_in_body_of_other_ticket() {
    let home = board();
    seed_ticket(&home, "T-0036");
    let other = seed_with(&home, "T-0041", Seed { body: "이 작업은 [[T-0036]] 뒤에 온다·(T-0036) 참고", ..OPEN });
    assert_eq!(reid(&home, &["T-0036=T-0250"]).code, 0);
    let (_, body) = load(&other);
    assert!(body.contains("[[T-0250]]") && body.contains("(T-0250)") && !body.contains("T-0036"), "{body}");
}

#[test]
fn reid_boundary_no_false_substitution() {
    let home = board();
    seed_ticket(&home, "T-0036");
    let wiki = seed_wiki(&home, "0002-boundary.md", "hit [[T-0036]] T-0036 ; skip T-00361 T-0036abc fooT-0036 T-0036-2 T-0036_x\n");
    assert_eq!(reid(&home, &["T-0036=T-0250"]).code, 0);
    assert_eq!(std::fs::read_to_string(wiki).unwrap(), "hit [[T-0250]] T-0250 ; skip T-00361 T-0036abc fooT-0036 T-0036-2 T-0036_x\n");
}

// ── 거절 ────────────────────────────────────────────────────────────────

#[test]
fn reid_same_old_new_rejected() {
    let home = board();
    seed_ticket(&home, "T-0036");
    let result = reid(&home, &["T-0036=T-0036"]);
    assert_eq!(result.code, 2);
    assert!(result.err.contains("같다"));
    assert_eq!(ids_on_disk(&home), ids(&["T-0036"]));
}

#[test]
fn reid_invalid_new_id_format_rejected() {
    let home = board();
    seed_ticket(&home, "T-0036");
    let result = reid(&home, &["T-0036=not-an-id"]);
    assert_eq!(result.code, 2);
    assert!(result.err.contains("not-an-id 는 티켓 번호가 아니다"));
    assert_eq!(ids_on_disk(&home), ids(&["T-0036"]));
}

#[test]
fn reid_invalid_new_id_checked_before_old_lookup() {
    let home = board();
    let result = reid(&home, &["T-9999=bad"]);
    assert_eq!(result.code, 2);
    assert!(result.err.contains("bad 는 티켓 번호가 아니다"));
}

#[test]
fn reid_invalid_old_id_format_rejected() {
    for malformed in ["T-*", "T-00?6", "T-[0-9]*", "T-0036-*", "not-an-id", "T-"] {
        let home = board();
        seed_ticket(&home, "T-0036");
        let result = reid(&home, &[&format!("{malformed}=T-0250")]);
        assert_eq!(result.code, 2, "{malformed}");
        assert!(result.err.contains(&format!("{malformed} 는 티켓 번호가 아니다")), "{malformed}: {}", result.err);
        assert_eq!(ids_on_disk(&home), ids(&["T-0036"]));
    }
}

#[test]
fn reid_glob_old_id_does_not_silently_match_existing() {
    let home = board();
    seed_ticket(&home, "T-0036");
    assert_eq!(reid(&home, &["T-*=T-0250"]).code, 2);
    assert_eq!(ids_on_disk(&home), ids(&["T-0036"]));
}

#[test]
fn reid_glob_matches_numeric_prefix_ticket_but_canonical_mismatch_aborts() {
    let home = board();
    seed_ticket(&home, "T-0036-001");
    let result = reid(&home, &["T-0036=T-0250"]);
    assert_eq!(result.code, 2);
    assert!(result.err.contains("T-0036 를 찾지 못했다"), "{}", result.err);
    assert_eq!(ids_on_disk(&home), ids(&["T-0036-001"]));
}

#[test]
fn reid_legacy_and_numeric_prefix_coexist_targets_exact_canonical() {
    let home = board();
    seed_ticket(&home, "T-0036");
    seed_ticket(&home, "T-0036-001");
    assert_eq!(reid(&home, &["T-0036=T-0250"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-0250", "T-0036-001"]));
    assert!(home.tickets().join("open/T-0250-slug.md").exists() && home.tickets().join("open/T-0036-001-slug.md").exists());
}

#[test]
fn reid_old_not_found_aborts() {
    let home = board();
    seed_ticket(&home, "T-0036");
    let result = reid(&home, &["T-9999=T-0250"]);
    assert_eq!(result.code, 2);
    assert!(result.err.contains("T-9999 를 찾지 못했다"));
    assert_eq!(ids_on_disk(&home), ids(&["T-0036"]));
}

#[test]
fn reid_collision_with_existing_aborts() {
    let home = board();
    seed_ticket(&home, "T-0001");
    seed_ticket(&home, "T-0002");
    let result = reid(&home, &["T-0001=T-0002"]);
    assert_eq!(result.code, 1);
    assert_eq!(result.err, "멈춤: T-0002 는 이미 있다\n바뀐 것 없음\n");
    assert_eq!(ids_on_disk(&home), ids(&["T-0001", "T-0002"]));
}

#[test]
fn reid_collision_normalizes_zero_pad_width() {
    let home = board();
    seed_ticket(&home, "T-0002");
    seed_ticket(&home, "T-foo-005");
    let result = reid(&home, &["T-foo-005=T-002"]);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("T-0002 는 이미 있다"));
    assert_eq!(ids_on_disk(&home), ids(&["T-0002", "T-foo-005"]));
}

#[test]
fn reid_collision_with_draft_ticket_aborts() {
    let home = board();
    seed_status(&home, "T-0250", "draft");
    seed_ticket(&home, "T-0036");
    let result = reid(&home, &["T-0036=T-0250"]);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("T-0250 는 이미 있다"));
    assert_eq!(ids_on_disk(&home), ids(&["T-0036", "T-0250"]));
}

// ── 잡은 티켓 ───────────────────────────────────────────────────────────

/// 다른 사용자나 이 PC 에 없는 task 가 잡은 산 티켓만 막는다. 이 PC 의 다른 task 가 잡은 것과 끝난 티켓은 바꾼다.
#[test]
fn a_ticket_held_elsewhere_is_not_renumbered() {
    for (owner, status, wanted) in [
        ("alice/other", "claimed", 1),
        ("alice/proj", "claimed", 1),
        ("me/gone", "blocked", 1),
        ("me/proj", "claimed", 0),
        ("proj", "claimed", 0),
        ("alice/other", "done", 0),
    ] {
        let home = board();
        home.write_leases(r#"{"leases": [], "tasks": [{"name": "proj", "prefix": null}]}"#);
        seed_with(&home, "T-0036", Seed { status, claimed_by: Some(owner), ..OPEN });
        let result = reid(&home, &["T-0036=T-0250"]);
        assert_eq!(result.code, wanted, "{owner} {status}: {}", result.err);
        if wanted == 1 {
            assert_eq!(result.err, format!("멈춤: T-0036 는 {owner} 이 잡았다. 그쪽이 놓거나 끝낸 뒤에 바꾼다\n바뀐 것 없음\n"));
            assert_eq!(ids_on_disk(&home), ids(&["T-0036"]));
        } else {
            let (fm, _) = load(&home.tickets().join(status).join("T-0250-slug.md"));
            assert_eq!((fm.get("id"), fm.get("claimed_by")), (Some(&s("T-0250")), Some(&s(owner))));
        }
    }
}

// ── 짝 여럿과 지난 번호 ─────────────────────────────────────────────────

#[test]
fn several_pairs_a_range_and_a_swap_move_together() {
    let home = board();
    for (tid, body) in [("T-0012", "하나 T-0013"), ("T-0013", "둘 T-0012"), ("T-0015", "셋 T-0012, T-0015")] {
        seed_with(&home, tid, Seed { body, ..OPEN });
    }
    seed_round(&home, "T-0012", "01-developer.md", "T-0012 의 라운드\n");
    seed_round(&home, "T-0013", "01-developer.md", "T-0013 의 라운드\n");
    assert_eq!(reid(&home, &["T-0012=T-0013", "T-0013=T-0012"]).code, 0);
    let text = |tid: &str| std::fs::read_to_string(home.tickets().join(format!("open/{tid}-slug.md"))).unwrap();
    assert!(text("T-0013").contains("# T-0013 — t\n하나 T-0012\n") && text("T-0013").contains("formerly: [T-0012]\n"), "{}", text("T-0013"));
    assert!(text("T-0012").contains("# T-0012 — t\n둘 T-0013\n") && text("T-0012").contains("formerly: [T-0013]\n"));
    assert!(text("T-0015").contains("셋 T-0013, T-0015"));
    let round = |tid: &str| std::fs::read_to_string(rounds_dir(&home, tid).join("01-developer.md")).unwrap();
    assert_eq!((round("T-0012").as_str(), round("T-0013").as_str()), ("T-0012 의 라운드\n", "T-0013 의 라운드\n"));
    // 범위는 있는 번호만 옮긴다.
    assert_eq!(reid(&home, &["T-0012..T-0015=T-0112"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-0112", "T-0113", "T-0115"]));
    // 처음 번호는 이제 T-0113 이다. 지난 번호는 다른 티켓에 쓰지 않고, 자기 지난 번호로는 돌아간다.
    let taken = reid(&home, &["T-0115=T-0012"]);
    assert_eq!((taken.code, taken.err.as_str()), (1, "멈춤: T-0012 는 T-0112 의 지난 번호라 쓸 수 없다\n바뀐 것 없음\n"));
    assert_eq!(reid(&home, &["T-0115=T-0015"]).code, 0);
    assert!(!text("T-0015").contains("T-0015]") && text("T-0015").contains("formerly: [T-0115]\n"), "{}", text("T-0015"));
    // 다음 번호는 지난 번호 뒤다.
    assert_eq!(pm_infra::ticket_store::next_id(&home.engine_home(), &common::null_out(), None).unwrap(), "T-0116");
}

#[test]
fn wrong_pairs_are_refused_before_anything() {
    let home = board();
    for tid in ["T-0012", "T-0013"] {
        seed_ticket(&home, tid);
    }
    for (args, wanted) in [
        (&["T-0012", "T-0112"][..], "멈춤: 새 번호가 없다. 지금 번호=새 번호 로 적는다. 예: pm board reid T-0012=T-0112\n바뀐 것 없음\n"),
        (&["T-0012=T-0112", "T-0013=T-112"], "새 번호 T-112 를 두 번 적었다"),
        (&["T-0012=T-0112", "T-0012=T-0113"], "T-0012 를 두 번 적었다"),
    ] {
        let run = reid(&home, args);
        assert!(run.code == 2 && run.err.contains(wanted), "{args:?}: {run:?}");
    }
    assert_eq!(reid(&home, &["T-0012=T-0112"]).code, 0);
    let moved = reid(&home, &["T-0012=T-0200", "T-0013=T-0113"]);
    assert_eq!((moved.code, moved.err.as_str()), (1, "멈춤: T-0012 는 T-0112 로 바뀌었다. 다시 부른다: `pm board reid T-0112=T-0200 T-0013=T-0113`\n이 PC 의 기록만 맞추려면: `pm board reid T-0012=T-0112`\n바뀐 것 없음\n"));
    let part = reid(&home, &["T-0012=T-0112", "T-0013=T-0113"]);
    assert!(part.code == 1 && part.err.contains("`pm board reid T-0013=T-0113`"), "{}", part.err);
    let two = reid(&home, &["T-0112=T-aa-112", "T-0013=T-bb-13", "--user-ack", "aa"]);
    assert_eq!(two.code, 1, "{two:?}");
    assert_eq!(ids_on_disk(&home), ids(&["T-0013", "T-0112"]));
}

// ── 고치는 파일 ─────────────────────────────────────────────────────────

/// 홈 뿌리의 추적하는 md 는 고치고 출하 문서는 두며, UTF-8 이 아닌 문서가 있으면 아무것도 바꾸지 않는다.
#[test]
fn documents_are_changed_kept_or_stop_the_command() {
    let home = board();
    seed_with(&home, "T-0036", Seed { body: "`T-0036`\n```\npm board show T-0036\n```\n[글](T-0036-slug.md) wip/T-0036-full", ..OPEN });
    let top = home.write("README.md", "T-0036 뒤에\r\nT-00360\r\n");
    let shipped = home.write(".project_manager/wiki/pm_role.md", "예: T-0036\n");
    home.write(".project_manager/engine.manifest", ".project_manager/wiki/pm_role.md\n");
    assert_eq!(reid(&home, &["T-0036=T-0250"]).code, 0);
    let text = std::fs::read_to_string(home.tickets().join("open/T-0250-slug.md")).unwrap();
    assert!(text.contains("`T-0250`\n```\npm board show T-0250\n```\n[글](T-0250-slug.md) wip/T-0036-full"), "{text}");
    assert_eq!(std::fs::read_to_string(&top).unwrap(), "T-0250 뒤에\r\nT-00360\r\n");
    assert_eq!(std::fs::read_to_string(&shipped).unwrap(), "예: T-0036\n");
    let bad = home.root.join(".project_manager/wiki/bad.md");
    std::fs::write(&bad, b"\xff\xfe T-0250").unwrap();
    let run = reid(&home, &["T-0250=T-0300"]);
    assert!(run.code == 1 && run.err.contains("bad.md 는 UTF-8 이 아니라") && run.err.ends_with("바뀐 것 없음\n"), "{run:?}");
    assert_eq!(ids_on_disk(&home), ids(&["T-0250"]));
}

/// 앱이 읽는 꼴.
#[test]
fn the_preview_is_also_json() {
    let home = board();
    seed_ticket(&home, "T-0036");
    let run = reid(&home, &["T-0036=T-new-1", "--dry-run", "--json"]);
    assert_eq!(run.code, 0, "{}", run.err);
    let row = pm_pycompat::pyjson::loads(run.out.trim()).unwrap();
    assert!(run.out.starts_with(r#"{"changes": [["T-0036", "T-new-1"]], "lines": ["#), "{}", run.out);
    let lines = |row: &pm_pycompat::pyjson::JValue| match row.get("lines") {
        Some(pm_pycompat::pyjson::JValue::Arr(lines)) => lines.iter().map(|line| format!("{}\n", line.as_str().unwrap())).collect::<String>(),
        other => panic!("{other:?}"),
    };
    let shown = reid(&home, &["T-0036=T-new-1", "--dry-run"]).out;
    assert!(lines(&row) == shown && shown.contains("새 프리픽스 new 가 생긴다"), "{shown}");
    assert_eq!(row.get("command").and_then(|value| value.as_str()), Some("pm board reid T-0036=T-new-1 --user-ack new"));
    assert_eq!(reid(&home, &["T-0036=T-0250", "--dry-run"]).out.matches("새 프리픽스").count(), 0);
    assert_eq!(home.pm(&["reid", "T-0036=T-0250", "--json"]).code, 2);
    // 이미 바꾼 번호에도 같은 글이 있다.
    assert_eq!(reid(&home, &["T-0036=T-0250"]).code, 0);
    let again = reid(&home, &["T-0036=T-0250", "--dry-run", "--json"]);
    let shown = reid(&home, &["T-0036=T-0250", "--dry-run"]).out;
    assert!(again.code == 0 && shown.contains("이미 T-0250 로 바뀌었다"), "{again:?}");
    assert_eq!(lines(&pm_pycompat::pyjson::loads(again.out.trim()).unwrap()), shown);
}

// ── dry-run·재실행·홈 git·board git ─────────────────────────────────────

#[test]
fn reid_dry_run_no_write() {
    let home = board();
    seed_ticket(&home, "T-0036");
    seed_wiki(&home, "0001-x.md", "ref [[T-0036]]\n");
    let result = reid(&home, &["T-0036=T-0250", "--dry-run"]);
    assert_eq!(result.code, 0);
    assert!(result.out.starts_with("바꿀 것\n  T-0036 → T-0250\n") && result.out.ends_with("실행: `pm board reid T-0036=T-0250`\n"), "{}", result.out);
    assert_eq!(ids_on_disk(&home), ids(&["T-0036"]));
}

#[test]
fn reid_dry_run_reports_scale() {
    let home = board();
    seed_ticket(&home, "T-0036");
    seed_wiki(&home, "0001-x.md", "ref [[T-0036]] and T-0036\n");
    let result = reid(&home, &["T-0036=T-0250", "--dry-run"]);
    assert_eq!(result.code, 0);
    assert!(result.out.contains("  티켓 1, 다른 티켓과 문서의 글 2곳 (파일 1개)\n"), "{}", result.out);
}

#[test]
fn reid_second_identical_run_is_noop() {
    let home = board();
    seed_ticket(&home, "T-0036");
    let wiki = seed_wiki(&home, "0001-x.md", "ref [[T-0036]]\n");
    assert_eq!(reid(&home, &["T-0036=T-0250"]).code, 0);
    let after_first = std::fs::read_to_string(&wiki).unwrap();
    let again = reid(&home, &["T-0036=T-0250"]);
    assert_eq!((again.code, again.out.as_str()), (0, "T-0036 는 이미 T-0250 로 바뀌었다\n바꿀 것이 없다\n"));
    assert_eq!(ids_on_disk(&home), ids(&["T-0250"]));
    assert_eq!(std::fs::read_to_string(&wiki).unwrap(), after_first);
}

#[test]
fn reid_home_git_dirty_does_not_block_dry_run() {
    let home = board();
    seed_ticket(&home, "T-0036");
    let result = home.pm(&["reid", "T-0036=T-0250", "--dry-run"]);
    assert_eq!(result.code, 0);
    assert!(result.out.starts_with("바꿀 것\n"));
}

/// Python 은 board git 함수를 바꿔 끼운다. 여기서는 실제 board git 홈에서 커밋 글과 범위를 본다.
#[test]
fn reid_board_git_commit_when_separated() {
    let home = Home::board_git("reid-bg", Some("me"), false);
    let ticket = seed_ticket(&home, "T-0036");
    let result = home.pm(&["reid", "T-0036=T-0250"]);
    assert_eq!(result.code, 0, "{}", result.err);
    let shown = home.git(&home.board_root, &["show", "--no-renames", "--name-only", "--format=%s", "HEAD"]);
    let mut lines = shown.lines();
    assert_eq!(lines.next(), Some("이름 바꾸기 T-0036 → T-0250"));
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
        child = Some(spawn(&home, &["reid", "T-0036=T-0250"]));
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
        let mut child = spawn(&home, &["reid", "T-0036=T-0250", "--dry-run"]);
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
        ["pm", "board", "reid", "T-0036=T-billing-036", "--user-ack", "billing", "--dry-run"].iter().map(Into::into).collect();
    let parsed = pm_cli::cli::parse(argv).unwrap();
    match parsed.command {
        pm_cli::cli::PmCommand::Board(command) => assert_eq!(command.name(), "reid"),
        _ => panic!("board 명령이 아니다"),
    }
    let home = board();
    seed_ticket(&home, "T-0036");
    let result = reid(&home, &["T-0036=T-billing-036", "--user-ack", "billing", "--dry-run"]);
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
    assert_eq!(reid(&home, &["T-0036=T-0250"]).code, 0);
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
    assert_eq!(reid(&home, &["T-0036=T-0250"]).code, 0);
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
    let result = reid(&home, &["T-0036=T-0250"]);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("tickets/rounds/T-0250 가 이미 있다"), "{}", result.err);
    assert_eq!(ids_on_disk(&home), ids(&["T-0036"]));
    assert!(std::fs::read_to_string(rounds_dir(&home, "T-0036").join("01-developer.md")).unwrap().contains("A\n"));
    assert!(std::fs::read_to_string(rounds_dir(&home, "T-0250").join("01-developer.md")).unwrap().contains("B\n"));
}

#[test]
fn reid_without_rounds_is_unaffected() {
    let home = board();
    seed_ticket(&home, "T-0036");
    assert_eq!(reid(&home, &["T-0036=T-0250"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-0250"]));
    assert!(!rounds_dir(&home, "T-0250").exists());
}

const IGNORED: &str = ".project_manager/wiki/notes.md";

/// 원격이 있는 홈. `notes.md` 는 git 이 무시한다.
fn shared_board() -> Home {
    let home = board();
    seed_ticket(&home, "T-0050");
    home.write(".gitignore", "notes.md\nwiki/board.md\n.project_manager/.local/\nlocal.conf\n");
    home.write(IGNORED, "T-0050 을 하는 중\n");
    home.with_home_remote();
    home
}

/// 올리는 동안 다른 세션이 저장한 글은 남는다(push 훅이 그 세션이다).
#[cfg(unix)]
#[test]
fn text_saved_in_an_ignored_document_during_the_push_stays() {
    let home = shared_board();
    let state = home.root.join(IGNORED);
    common::fake_exec::write_executable(&home.root.join(".git/hooks/pre-push"), &format!("#!/bin/sh\necho '나중 줄 T-0050' >> '{}'\n", state.display()));
    let run = home.pm(&["reid", "T-0050=T-0060"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(std::fs::read_to_string(&state).unwrap(), "T-0060 을 하는 중\n나중 줄 T-0060\n");
    // 올리지 못하면 그대로다.
    common::fake_exec::write_executable(&home.root.join(".git/hooks/pre-push"), "#!/bin/sh\nexit 1\n");
    assert_eq!(home.pm(&["reid", "T-0060=T-0070"]).code, 1);
    assert_eq!(std::fs::read_to_string(&state).unwrap(), "T-0060 을 하는 중\n나중 줄 T-0060\n");
}

/// 원격이 앞서면 받은 뒤 다시 정한다. 새로 온 글도 고치고, 결과는 한 번만 낸다.
#[test]
fn a_remote_that_moved_ahead_is_planned_again() {
    let home = shared_board();
    let other = home.tmp.0.join("other");
    home.git(&home.tmp.0, &["clone", "-q", home.tmp.0.join("home-remote.git").to_str().unwrap(), other.to_str().unwrap()]);
    std::fs::write(other.join("note.md"), "다른 PC T-0050\n").unwrap();
    for args in [&["add", "-A"][..], &["commit", "-q", "-m", "other"], &["push", "-q"]] {
        home.git(&other, args);
    }
    let run = home.pm(&["reid", "T-0050=T-0060"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(run.out.matches("바꾼 것").count(), 1, "{}", run.out);
    assert_eq!(std::fs::read_to_string(home.root.join("note.md")).unwrap(), "다른 PC T-0060\n");
}

/// 다른 PC 가 먼저 바꾸면, 같은 번호면 이 PC 의 기록만 맞추고 다른 번호면 멈춘다.
#[test]
fn a_number_changed_first_on_another_pc_is_seen() {
    let home = shared_board();
    let other = home.tmp.0.join("other");
    home.git(&home.tmp.0, &["clone", "-q", home.tmp.0.join("home-remote.git").to_str().unwrap(), other.to_str().unwrap()]);
    let first = common::pm_in(&home.tmp, &other, &other, &["reid", "T-0050=T-0060"], &[]);
    assert_eq!(first.code, 0, "{first:?}");
    let differs = home.pm(&["reid", "T-0050=T-0070"]);
    assert!(differs.code == 1 && differs.err.contains("`pm board reid T-0060=T-0070`"), "{differs:?}");
    let same = home.pm(&["reid", "T-0050=T-0060"]);
    assert_eq!(same.code, 0, "{same:?}");
    assert!(same.out.starts_with("T-0050 는 이미 T-0060 로 바뀌었다\n"), "{}", same.out);
    assert_eq!(ids_on_disk(&home), ids(&["T-0060"]));
    assert_eq!(std::fs::read_to_string(home.root.join(IGNORED)).unwrap(), "T-0060 을 하는 중\n");
}

// ── 문서의 링크, 읽지 못한 티켓, 이미 바뀐 번호 ─────────────────────────────

/// 고치는 문서를 가리키는 링크는 따로 고치지 않는다. 다른 곳을 가리키면 바뀔 때만 멈춘다.
#[cfg(unix)]
#[test]
fn a_link_to_a_changed_document_is_not_a_second_document() {
    let home = board();
    seed_ticket(&home, "T-0036");
    let real = home.write("CLAUDE.md", "T-0036 뒤에\n");
    std::os::unix::fs::symlink("CLAUDE.md", home.root.join("AGENTS.md")).unwrap();
    let run = reid(&home, &["T-0036=T-0250"]);
    assert!(run.code == 0 && run.out.contains("다른 티켓과 문서의 글 1곳 (파일 1개)"), "{run:?}");
    assert_eq!(std::fs::read_to_string(&real).unwrap(), "T-0250 뒤에\n");
    assert!(std::fs::symlink_metadata(home.root.join("AGENTS.md")).unwrap().file_type().is_symlink());
    let outside = home.write("notes.txt", "T-0250\n");
    std::os::unix::fs::symlink(&outside, home.root.join("NOTES.md")).unwrap();
    assert_eq!(reid(&home, &["T-0250=T-0300"]).code, 1);
    assert_eq!(ids_on_disk(&home), ids(&["T-0250"]));
}

/// 읽지 못한 티켓 때문에 멈추면 미리보기도 실행도 어느 줄이 왜 틀렸는지 낸다.
#[test]
fn an_unreadable_ticket_is_explained_by_both() {
    let home = board();
    seed_ticket(&home, "T-0036");
    home.write(".project_manager/wiki/tickets/open/T-0037-x.md", "---\nid: T-0037\ndesign: required: 콜론\n---\n# T-0037\n");
    commit_all(&home);
    let shown = home.pm(&["reid", "T-0036=T-0250", "--dry-run"]);
    let done = home.pm(&["reid", "T-0036=T-0250"]);
    assert_eq!((shown.code, done.code), (1, 1));
    assert!(shown.err.contains("T-0037-x.md") && shown.err.lines().count() > 2, "{}", shown.err);
    assert_eq!(done.err, shown.err);
}

/// 이미 다른 번호로 바뀐 것을 부르면, 더 옮기는 명령과 이 PC 의 기록만 맞추는 명령을 함께 보인다.
#[test]
fn a_moved_number_shows_both_commands() {
    let home = board();
    seed_ticket(&home, "T-0001");
    assert_eq!(reid(&home, &["T-0001=T-0050"]).code, 0);
    assert_eq!(reid(&home, &["T-0050=T-0060"]).code, 0);
    let run = reid(&home, &["T-0001=T-0050"]);
    let wanted = "멈춤: T-0001 는 T-0060 로 바뀌었다. 다시 부른다: `pm board reid T-0060=T-0050`\n이 PC 의 기록만 맞추려면: `pm board reid T-0001=T-0060`\n바뀐 것 없음\n";
    assert_eq!((run.code, run.err.as_str()), (1, wanted));
    assert_eq!(reid(&home, &["T-0001=T-0060"]).code, 0);
}
