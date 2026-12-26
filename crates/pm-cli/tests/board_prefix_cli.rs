//! 접두 명령 — Python `test_board_prefix_cli.py` 의 명령 시험(이름 그대로). 순수 함수 시험은 `pm_core::prefix_rules::tests`,
//! 글을 고치는 시험은 `pm_core::rename_rules::tests` 에 있다.
//!
//! Python 은 홈 git 상태 읽기를 빈 글로 바꿔 두고 함수를 직접 부른다. 여기서는 실제 `pm` 을 홈 git(깨끗함)이 있는 임시 홈에서 돌린다.

use crate::common;

use common::{load, map, s, Home};
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

const AREAS_HEAD: &str = "| repo | prefix | git | verify | owner | base | protected | area_owner | ci | ask | release |\n|---|---|---|---|---|---|---|---|---|---|---|\n";
const BROKEN_TICKET: &str = "---\nid: T-foo-004\ntitle: 손상 티켓\ndesign: required: 인용 없는 콜론\n---\n# T-foo-004\n";
const LOCK_HOLD: Duration = Duration::from_millis(800);
const CHILD_LIMIT: Duration = Duration::from_secs(60);

fn board() -> Home {
    let home = Home::inline("pcli", Some("alice"));
    std::fs::create_dir_all(home.pm_dir().join("wiki/decisions")).unwrap();
    home.git(&home.root, &["init", "-q"]);
    home.git(&home.root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    home
}

/// 첫 쓰기 명령 전에 홈 git 을 깨끗하게(고쳐 쓰기의 "무관한 미커밋 변경" 줄이 시험마다 달라지지 않게).
fn commit_all(home: &Home) {
    home.git(&home.root, &["add", "-A"]);
    home.git(&home.root, &["commit", "-qm", "seed", "--allow-empty"]);
}

fn seed(home: &Home, tid: &str, created: &str, status: &str, slug: &str, body: &str) -> PathBuf {
    let path = home.tickets().join(status).join(format!("{tid}-{slug}.md"));
    let fm = map(vec![("id", s(tid)), ("title", s("t")), ("status", s(status)), ("created", s(created))]);
    common::dump(&path, &fm, &format!("# {tid} — t\n{body}\n"));
    path
}

fn seed_ticket(home: &Home, tid: &str) -> PathBuf {
    seed(home, tid, "2026-07-01", "open", "slug", "")
}

fn seed_created(home: &Home, tid: &str, created: &str) -> PathBuf {
    seed(home, tid, created, "open", "slug", "")
}

fn seed_wiki(home: &Home, name: &str, text: &str) -> PathBuf {
    home.write(&format!(".project_manager/wiki/decisions/{name}"), text)
}

fn seed_broken(home: &Home) -> PathBuf {
    let path = home.tickets().join("open/T-foo-004-slug.md");
    std::fs::write(&path, BROKEN_TICKET).unwrap();
    path
}

/// 상태 폴더와 `draft` 의 파일 이름에서 읽은 ID(머리말 `id` 가 있는 것만).
fn ids_on_disk(home: &Home) -> Vec<String> {
    let mut found = Vec::new();
    for status in ["open", "claimed", "blocked", "done", "draft"] {
        let Ok(entries) = std::fs::read_dir(home.tickets().join(status)) else { continue };
        for entry in entries {
            let path = entry.unwrap().path();
            if let Ok((fm, _)) = pm_infra::ticket_store::load_ticket(&path) {
                if let Some(id) = fm.get("id").and_then(|v| v.as_str()) {
                    found.push(id.to_string());
                }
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

fn run(home: &Home, args: &[&str]) -> common::Run {
    commit_all(home);
    let renames = matches!(args, ["prefix", action, ..] if *action != "list");
    if renames && !args.contains(&"--dry-run") { common::preview_then(|args| home.pm(args), args) } else { home.pm(args) }
}

fn areas(home: &Home, rows: &[&str]) -> PathBuf {
    home.write(".project_manager/areas.md", &format!("{AREAS_HEAD}{}", rows.iter().map(|r| format!("{r}\n")).collect::<String>()))
}

// ── rename / strip ──────────────────────────────────────────────────────

#[test]
fn rename_no_collision_swaps_prefix_and_files() {
    let home = board();
    seed_ticket(&home, "T-foo-001");
    seed_ticket(&home, "T-foo-002");
    let wiki = seed_wiki(&home, "0001-x.md", "refs [[T-foo-001]] and T-foo-002\n");
    assert_eq!(run(&home, &["prefix", "rename", "foo", "bar", "--user-ack", "bar"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-bar-001", "T-bar-002"]));
    assert_eq!(load(&home.tickets().join("open/T-bar-001-slug.md")).0.get("id"), Some(&s("T-bar-001")));
    assert_eq!(std::fs::read_to_string(wiki).unwrap(), "refs [[T-bar-001]] and T-bar-002\n");
}

#[test]
fn rename_collision_guides_to_merge_and_aborts() {
    let home = board();
    seed_ticket(&home, "T-foo-003");
    seed_ticket(&home, "T-bar-003");
    let result = run(&home, &["prefix", "rename", "foo", "bar"]);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("같은 번호가 이미 있다: ") && result.err.contains("merge foo --into bar"), "{}", result.err);
    assert_eq!(ids_on_disk(&home), ids(&["T-bar-003", "T-foo-003"]));
}

#[test]
fn rename_to_none_strips_name() {
    let home = board();
    seed_ticket(&home, "T-foo-005");
    assert_eq!(run(&home, &["prefix", "rename", "foo", "none"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-0005"]));
}

#[test]
fn rename_none_to_prefix_applies_name() {
    let home = board();
    seed_ticket(&home, "T-0005");
    assert_eq!(run(&home, &["prefix", "rename", "none", "foo", "--user-ack", "foo"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-foo-005"]));
}

#[test]
fn rename_same_src_dst_rejected() {
    let home = board();
    seed_ticket(&home, "T-foo-001");
    let result = run(&home, &["prefix", "rename", "foo", "foo"]);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("같다"), "{}", result.err);
}

#[test]
fn rename_invalid_dst_format_rejected() {
    let home = board();
    seed_ticket(&home, "T-foo-001");
    let result = run(&home, &["prefix", "rename", "foo", "Bad-Name"]);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("형식"), "{}", result.err);
    assert_eq!(ids_on_disk(&home), ids(&["T-foo-001"]));
}

#[test]
fn rename_no_matching_tickets_is_noop() {
    let home = board();
    seed_ticket(&home, "T-0001");
    let result = run(&home, &["prefix", "rename", "ghost", "bar"]);
    assert_eq!(result.code, 0);
    assert!(result.out.contains("티켓이 없다"), "{}", result.out);
}

#[test]
fn rename_fold_reuses_existing_dst_canonical_case() {
    let home = board();
    seed_ticket(&home, "T-AAA-001");
    seed_ticket(&home, "T-bbb-002");
    assert_eq!(run(&home, &["prefix", "rename", "bbb", "aaa"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-AAA-001", "T-AAA-002"]));
}

#[test]
fn rename_to_new_prefix_still_allowed() {
    let home = board();
    seed_ticket(&home, "T-AAA-001");
    seed_ticket(&home, "T-bbb-001");
    assert_eq!(run(&home, &["prefix", "rename", "bbb", "ccc", "--user-ack", "ccc"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-AAA-001", "T-ccc-001"]));
}

#[test]
fn rename_source_is_case_insensitive() {
    let home = board();
    seed_ticket(&home, "T-AAA-001");
    seed_ticket(&home, "T-AAA-002");
    assert_eq!(run(&home, &["prefix", "rename", "aaa", "bbb", "--user-ack", "bbb"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-bbb-001", "T-bbb-002"]));
}

#[test]
fn rename_polluted_fold_namespace_collides() {
    let home = board();
    seed(&home, "T-AAA-001", "2026-07-01", "open", "upper", "");
    seed(&home, "T-aaa-001", "2026-07-01", "open", "lower", "");
    let result = run(&home, &["prefix", "rename", "aaa", "ccc"]);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("같은 번호가 이미 있다: "), "{}", result.err);
    assert_eq!(ids_on_disk(&home), ids(&["T-AAA-001", "T-aaa-001"]));
}

#[test]
fn strip_equals_rename_to_none() {
    let home = board();
    seed_ticket(&home, "T-foo-005");
    seed_ticket(&home, "T-foo-006");
    assert_eq!(run(&home, &["prefix", "strip", "foo"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-0005", "T-0006"]));
}

#[test]
fn strip_dry_run_no_write() {
    let home = board();
    seed_ticket(&home, "T-foo-005");
    let result = run(&home, &["prefix", "strip", "foo", "--dry-run"]);
    assert_eq!(result.code, 0);
    assert!(result.out.starts_with("바꿀 것\n"));
    assert_eq!(ids_on_disk(&home), ids(&["T-foo-005"]));
}

/// 접두를 바꾸면 등록부의 칸과 task 의 접두도 함께 바뀐다. 남이 잡은 티켓이 하나라도 있으면 아무것도 바꾸지 않는다.
#[test]
fn the_prefix_cells_and_the_task_follow() {
    let home = board();
    home.write_leases(r#"{"leases": [], "tasks": [{"name": "one", "prefix": "FOO"}, {"name": "two", "prefix": "bar"}]}"#);
    let path = areas(&home, &["| shop | foo | g:shop |  |  |  |  |  |", "| api | bar | g:api |  |  |  |  |  |"]);
    let held = seed_ticket(&home, "T-foo-001");
    seed_ticket(&home, "T-foo-002");
    let before = std::fs::read_to_string(&held).unwrap();
    std::fs::write(&held, before.replacen("status: open", "status: open\nclaimed_by: bob/one", 1)).unwrap();
    let refused = run(&home, &["prefix", "rename", "foo", "baz", "--user-ack", "baz"]);
    assert_eq!((refused.code, refused.err.as_str()), (1, "멈춤: T-foo-001 는 bob/one 이 잡았다. 그쪽이 놓거나 끝낸 뒤에 바꾼다\n바뀐 것 없음\n"));
    assert!(std::fs::read_to_string(&path).unwrap().contains("| shop | foo |"));
    std::fs::write(&held, before).unwrap();
    assert_eq!(run(&home, &["prefix", "rename", "foo", "baz", "--user-ack", "baz"]).code, 0);
    let prefixes = || -> Vec<Option<String>> { pm_infra::pool_store::list_tasks(&home.engine_home()).unwrap().into_iter().map(|task| task.prefix).collect() };
    assert_eq!(prefixes(), [Some("baz".to_string()), Some("bar".to_string())]);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("| shop | baz | g:shop |") && text.contains("| api | bar | g:api |"), "{text}");
    // 지난 번호는 다시 쓰지 않는다: baz 를 비우고 다시 합쳐도 002 뒤다.
    assert_eq!(run(&home, &["prefix", "strip", "baz"]).code, 0);
    assert_eq!(prefixes()[0], None);
    seed_ticket(&home, "T-qux-001");
    assert_eq!(run(&home, &["prefix", "merge", "qux", "--into", "baz", "--user-ack", "baz"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-0001", "T-0002", "T-baz-003"]));
}

// ── merge ───────────────────────────────────────────────────────────────

#[test]
fn merge_append_default_numbering() {
    let home = board();
    seed_created(&home, "T-0001", "2026-01-01");
    seed_created(&home, "T-0002", "2026-01-02");
    seed_created(&home, "T-foo-001", "2026-06-10");
    seed_created(&home, "T-foo-002", "2026-06-05");
    assert_eq!(run(&home, &["prefix", "merge", "foo", "--into", "none"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-0001", "T-0002", "T-0003", "T-0004"]));
}

#[test]
fn merge_append_preserves_target_numbers() {
    let home = board();
    seed_created(&home, "T-acc-005", "2026-01-01");
    seed_created(&home, "T-foo-001", "2026-06-01");
    assert_eq!(run(&home, &["prefix", "merge", "foo", "--into", "acc"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-acc-005", "T-acc-006"]));
}

#[test]
fn merge_reorder_chronological_renumbers_all() {
    let home = board();
    seed_created(&home, "T-0009", "2026-06-04");
    seed_created(&home, "T-foo-001", "2026-06-01");
    seed_created(&home, "T-foo-002", "2026-06-08");
    assert_eq!(run(&home, &["prefix", "merge", "foo", "--into", "none", "--reorder-chronological"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-0001", "T-0002", "T-0003"]));
}

#[test]
fn merge_reorder_swap_survives_file_rename() {
    let home = board();
    seed_created(&home, "T-foo-001", "2026-06-08");
    seed_created(&home, "T-foo-002", "2026-06-01");
    seed_created(&home, "T-bar-001", "2026-06-04");
    assert_eq!(run(&home, &["prefix", "merge", "bar", "--into", "foo", "--reorder-chronological"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-foo-001", "T-foo-002", "T-foo-003"]));
    assert_eq!(load(&home.tickets().join("open/T-foo-001-slug.md")).0.get("id"), Some(&s("T-foo-001")));
}

#[test]
fn merge_into_self_rejected() {
    let home = board();
    seed_ticket(&home, "T-foo-001");
    let result = run(&home, &["prefix", "merge", "foo", "--into", "foo"]);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("합칠 접두에도 있다"), "{}", result.err);
}

#[test]
fn merge_no_source_tickets_is_noop() {
    let home = board();
    seed_ticket(&home, "T-0001");
    let result = run(&home, &["prefix", "merge", "ghost", "--into", "none"]);
    assert_eq!(result.code, 0);
    assert_eq!(result.out, "합칠 티켓이 없다. 바뀐 것 없음\n");
}

#[test]
fn merge_fold_reuses_existing_into_canonical_case() {
    let home = board();
    seed_ticket(&home, "T-AAA-001");
    seed_ticket(&home, "T-bbb-001");
    assert_eq!(run(&home, &["prefix", "merge", "bbb", "--into", "aaa"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-AAA-001", "T-AAA-002"]));
}

#[test]
fn merge_into_exact_canonical_case_appends() {
    let home = board();
    seed_ticket(&home, "T-AAA-001");
    seed_ticket(&home, "T-bbb-001");
    assert_eq!(run(&home, &["prefix", "merge", "bbb", "--into", "AAA"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-AAA-001", "T-AAA-002"]));
}

#[test]
fn merge_source_is_case_insensitive() {
    let home = board();
    seed_created(&home, "T-bbb-001", "2026-06-01");
    seed_created(&home, "T-AAA-001", "2026-08-01");
    assert_eq!(run(&home, &["prefix", "merge", "aaa", "--into", "bbb"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-bbb-001", "T-bbb-002"]));
}

#[test]
fn merge_source_case_insensitive_reorder() {
    let home = board();
    seed_created(&home, "T-bbb-001", "2026-08-01");
    seed_created(&home, "T-AAA-001", "2026-06-01");
    assert_eq!(run(&home, &["prefix", "merge", "aaa", "--into", "bbb", "--reorder-chronological"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-bbb-001", "T-bbb-002"]));
}

#[test]
fn merge_self_into_via_fold_rejected() {
    let home = board();
    seed_ticket(&home, "T-AAA-001");
    let result = run(&home, &["prefix", "merge", "aaa", "--into", "AAA"]);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("합칠 접두에도 있다"), "{}", result.err);
    assert_eq!(ids_on_disk(&home), ids(&["T-AAA-001"]));
}

#[test]
fn merge_dry_run_reports_scale_no_write() {
    let home = board();
    seed_ticket(&home, "T-0001");
    seed_ticket(&home, "T-foo-001");
    seed_wiki(&home, "0001-x.md", "see T-foo-001\n");
    let result = run(&home, &["prefix", "merge", "foo", "--into", "none", "--dry-run"]);
    assert_eq!(result.code, 0);
    assert!(result.out.starts_with("바꿀 것\n  T-foo-001 → T-0002\n  티켓 1, 다른 티켓과 문서의 글 1곳 (파일 1개)\n"), "{}", result.out);
    assert_eq!(ids_on_disk(&home), ids(&["T-0001", "T-foo-001"]));
}

// ── delete ──────────────────────────────────────────────────────────────

#[test]
fn delete_unregistered_prefix_confirm_only() {
    let home = board();
    seed_ticket(&home, "T-0001");
    let result = run(&home, &["prefix", "delete", "foo"]);
    assert_eq!(result.code, 0);
    assert!(result.out == "접두 foo 는 티켓도 등록도 없다. 바뀐 것 없음\n", "{}", result.out);
}

#[test]
fn delete_registered_prefix_clears_areas_cell() {
    let home = board();
    let path = areas(&home, &["| foo | foo | g:foo |  |  |  |  | alice |"]);
    let result = run(&home, &["prefix", "delete", "foo"]);
    assert_eq!(result.code, 0);
    assert!(result.out.starts_with("바꾼 것\n  foo → none\n"), "{}", result.out);
    let text = std::fs::read_to_string(path).unwrap();
    assert!(text.contains("| foo |  | g:foo |") && text.contains("| alice |"), "{text}");
}

#[test]
fn delete_dry_run_registered_no_write() {
    let home = board();
    let path = areas(&home, &["| foo | foo |  |  |  |  |  |  |"]);
    let before = std::fs::read(&path).unwrap();
    let result = run(&home, &["prefix", "delete", "foo", "--dry-run"]);
    assert_eq!(result.code, 0);
    assert!(result.out.starts_with("바꿀 것\n"));
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn areas_clear_prefix_cell_preserves_other_rows() {
    let home = board();
    let path = areas(&home, &["| foo | foo | g:foo |  |  |  |  |  |", "| bar | bar | g:bar |  |  |  |  |  |"]);
    assert_eq!(run(&home, &["prefix", "delete", "foo"]).code, 0);
    let text = std::fs::read_to_string(path).unwrap();
    assert!(text.contains("| foo |  | g:foo |") && text.contains("| bar | bar | g:bar |"), "{text}");
}

#[test]
fn delete_nonempty_prefix_fails_loud() {
    let home = board();
    seed_ticket(&home, "T-foo-001");
    let result = run(&home, &["prefix", "delete", "foo"]);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("티켓이 1개") && result.err.contains("rename") && result.err.contains("merge"), "{}", result.err);
    assert_eq!(ids_on_disk(&home), ids(&["T-foo-001"]));
}

#[test]
fn delete_count_is_case_insensitive() {
    let home = board();
    seed_ticket(&home, "T-aaa-001");
    let result = run(&home, &["prefix", "delete", "AAA"]);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("티켓이 1개"), "{}", result.err);
}

#[test]
fn delete_none_rejected() {
    let home = board();
    let result = run(&home, &["prefix", "delete", "none"]);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("지울 것이 없다"), "{}", result.err);
}

// ── 홈 git·board git ────────────────────────────────────────────────────

#[test]
fn home_git_dirty_does_not_block_dry_run() {
    let home = board();
    seed_ticket(&home, "T-foo-001");
    let result = home.pm(&["prefix", "rename", "foo", "bar", "--dry-run"]);
    assert_eq!(result.code, 0);
    assert!(result.out.starts_with("바꿀 것\n"));
}

/// Python 은 board git 함수를 바꿔 끼운다. 여기서는 실제 board git 홈에서 커밋 글과 범위를 본다.
#[test]
fn board_git_commit_when_separated() {
    let home = Home::board_git("pcli-bg", Some("alice"), false);
    let ticket = seed_ticket(&home, "T-foo-001");
    let result = home.pm(&["prefix", "rename", "foo", "bar", "--user-ack", "bar"]);
    assert_eq!(result.code, 0, "{}", result.err);
    let shown = home.git(&home.board_root, &["-c", "core.quotepath=false", "show", "--no-renames", "--name-only", "--format=%s", "HEAD"]);
    let mut lines = shown.lines();
    assert_eq!(lines.next(), Some("이름 바꾸기 T-foo-001 → T-bar-001"));
    let files: Vec<&str> = lines.filter(|l| !l.is_empty()).collect();
    let old = format!("tickets/open/{}", ticket.file_name().unwrap().to_string_lossy());
    assert!(files.contains(&old.as_str()) && files.iter().any(|f| f.starts_with("tickets/open/T-bar-001")), "{files:?}");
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

/// Python 은 잠금 함수를 엿본다(잡은 수·깊이·안에서 ID 가 바뀌었나). 여기서는 시험이 잠금을 쥔 동안 이름이 바뀌지 않고, 놓은 뒤 바뀐다.
#[test]
fn relabel_mutation_runs_under_single_board_lock() {
    let home = board();
    seed_ticket(&home, "T-foo-001");
    commit_all(&home);
    let mut child = None;
    pm_infra::fs::board_lock(&home.engine_home(), || {
        child = Some(spawn(&home, &["prefix", "rename", "foo", "bar", "--user-ack", "bar"]));
        std::thread::sleep(LOCK_HOLD);
        assert!(child.as_mut().unwrap().0.try_wait().unwrap().is_none());
        assert_eq!(ids_on_disk(&home), ids(&["T-foo-001"]));
        Ok(())
    })
    .unwrap();
    assert_eq!(wait(child.as_mut().unwrap()), 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-bar-001"]));
}

/// dry-run 은 잠금을 잡지 않는다 — 시험이 잠금을 쥔 채로도 끝난다.
#[test]
fn relabel_dry_run_takes_no_lock() {
    let home = board();
    seed_ticket(&home, "T-foo-001");
    commit_all(&home);
    let mut code = None;
    pm_infra::fs::board_lock(&home.engine_home(), || {
        let mut child = spawn(&home, &["prefix", "rename", "foo", "bar", "--dry-run"]);
        code = Some(wait(&mut child));
        Ok(())
    })
    .unwrap();
    assert_eq!(code, Some(0));
    assert_eq!(ids_on_disk(&home), ids(&["T-foo-001"]));
}

#[test]
fn relabel_includes_drafts_dir() {
    let home = board();
    seed_ticket(&home, "T-foo-001");
    let draft = seed(&home, "T-foo-002", "2026-07-01", "draft", "slug", "");
    assert_eq!(run(&home, &["prefix", "rename", "foo", "bar", "--user-ack", "bar"]).code, 0);
    let renamed = home.tickets().join("draft/T-bar-002-slug.md");
    assert!(renamed.exists() && !draft.exists());
    assert_eq!(load(&renamed).0.get("id"), Some(&s("T-bar-002")));
}

/// Python 은 충돌 판정을 꺼서 대상 파일 점유에 닿는다. 명령으로 닿는 같은 갈래는 라운드 폴더다 — 옮길 라운드 폴더의 대상 이름이 이미
/// 있으면 쓰기 전에 멈춘다(티켓·본문 그대로).
#[test]
fn relabel_dst_occupied_aborts_before_any_write() {
    let home = board();
    let src = seed(&home, "T-foo-001", "2026-07-01", "open", "slug", "src body");
    let wiki = seed_wiki(&home, "0001-x.md", "see T-foo-001\n");
    std::fs::create_dir_all(home.tickets().join("rounds/T-foo-001")).unwrap();
    std::fs::write(home.tickets().join("rounds/T-foo-001/01-a.md"), "a\n").unwrap();
    std::fs::create_dir_all(home.tickets().join("rounds/T-bar-001")).unwrap();
    std::fs::write(home.tickets().join("rounds/T-bar-001/keep.md"), "dst\n").unwrap();
    let result = run(&home, &["prefix", "rename", "foo", "bar", "--user-ack", "bar"]);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("tickets/rounds/T-bar-001 가 이미 있다") && result.err.ends_with("바뀐 것 없음\n"), "{}", result.err);
    assert!(src.exists());
    assert_eq!(load(&src).0.get("id"), Some(&s("T-foo-001")));
    assert_eq!(std::fs::read_to_string(wiki).unwrap(), "see T-foo-001\n");
    assert_eq!(std::fs::read_to_string(home.tickets().join("rounds/T-bar-001/keep.md")).unwrap(), "dst\n");
}

/// Python `rewrite_preserves_crlf_line_endings` 의 명령 쪽 — CRLF 참조 파일이 CRLF 그대로 고쳐진다.
#[test]
fn relabel_keeps_crlf_in_rewritten_reference() {
    let home = board();
    seed_ticket(&home, "T-foo-001");
    let wiki = seed_wiki(&home, "0001-x.md", "see T-foo-001 here\r\nnext\r\n");
    assert_eq!(run(&home, &["prefix", "rename", "foo", "bar", "--user-ack", "bar"]).code, 0);
    assert_eq!(std::fs::read(wiki).unwrap(), b"see T-bar-001 here\r\nnext\r\n");
}

// ── 못 읽는 티켓 ────────────────────────────────────────────────────────

/// 스캔이 건너뛴 티켓은 호출부(여기서는 `prefix list` 의 경고)에 이름으로 온다.
#[test]
fn scan_reports_the_skipped_ticket_to_its_caller() {
    let home = board();
    seed_ticket(&home, "T-foo-001");
    seed_broken(&home);
    let (rows, skipped) = pm_infra::prefix_registry::scan_prefix_tickets(&home.engine_home(), &common::null_out()).unwrap();
    assert_eq!(rows.iter().map(|row| row.ticket.id.clone()).collect::<Vec<_>>(), ["T-foo-001"]);
    assert_eq!(skipped, [home.tickets().join("open/T-foo-004-slug.md")]);
}

#[test]
fn id_reassigning_verbs_abort_on_an_unreadable_ticket() {
    let cases: [(&str, &[&str]); 3] = [
        ("prefix rename", &["prefix", "rename", "foo", "bar", "--user-ack", "bar"]),
        ("prefix merge", &["prefix", "merge", "foo", "--into", "bar", "--user-ack", "bar"]),
        ("prefix delete", &["prefix", "delete", "ghost"]),
    ];
    for (verb, args) in cases {
        let home = board();
        seed_ticket(&home, "T-foo-001");
        seed_broken(&home);
        let before = ids_on_disk(&home);
        let result = run(&home, args);
        assert_eq!(result.code, 1, "{verb}");
        assert!(result.err.contains("[중단]") && result.err.contains(verb), "{verb}: {}", result.err);
        assert!(result.err.contains("T-foo-004-slug.md") && result.err.contains("clobber"), "{verb}: {}", result.err);
        assert_eq!(ids_on_disk(&home), before);
        assert!(home.tickets().join("open/T-foo-001-slug.md").exists());
    }
}

#[test]
fn reid_aborts_on_an_unreadable_ticket() {
    let home = board();
    seed_ticket(&home, "T-0036");
    seed_broken(&home);
    let result = run(&home, &["reid", "T-0036=T-0250"]);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("[중단]") && result.err.contains("reid") && result.err.contains("clobber"), "{}", result.err);
    assert!(home.tickets().join("open/T-0036-slug.md").exists());
}

#[test]
fn dry_run_is_blocked_too() {
    let home = board();
    seed_ticket(&home, "T-foo-001");
    seed_broken(&home);
    let result = run(&home, &["prefix", "rename", "foo", "bar", "--dry-run"]);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("[중단]"), "{}", result.err);
}

#[test]
fn read_only_prefix_list_survives_the_unreadable_ticket() {
    let home = board();
    seed_ticket(&home, "T-foo-001");
    seed_broken(&home);
    let result = run(&home, &["prefix", "list"]);
    assert_eq!(result.code, 0);
    assert!(result.out.contains("foo"));
    assert!(result.err.contains("T-foo-004-slug.md") && !result.err.contains("[중단]"), "{}", result.err);
}

#[test]
fn healthy_board_is_unaffected() {
    let home = board();
    seed_ticket(&home, "T-foo-001");
    assert_eq!(run(&home, &["prefix", "rename", "foo", "bar", "--user-ack", "bar"]).code, 0);
    assert_eq!(ids_on_disk(&home), ids(&["T-bar-001"]));
}

// ── 접두만 맞는 ID(앞 티켓 함수·R2-09 명령) ──────────────────────────────

const MISSING_LEGACY_ID: &str = "T-0036";
const COEXISTING_PREFIXED_ID: &str = "T-0036-001";

/// `promote` 가 이 티켓의 명령이라 여섯 갈래 가운데 promote 를 여기서 본다(나머지 다섯은 R2-09 명령이라 함께 돈다).
#[test]
fn state_changing_commands_never_move_a_prefix_only_match() {
    let cases: [(&str, &str); 6] =
        [("block", "open"), ("unclaim", "claimed"), ("unblock", "blocked"), ("complete", "claimed"), ("promote", "open"), ("claim", "open")];
    for (mutation, status) in cases {
        let home = board();
        let path = seed(&home, COEXISTING_PREFIXED_ID, "2026-07-01", status, "slug", "");
        let mut args = vec![mutation, MISSING_LEGACY_ID];
        match mutation {
            "block" => args.extend(["--reason", "r"]),
            "complete" => args.extend(["--tests-pass", "--allow-missing-log"]),
            "claim" => {
                home.product_slot("code", 1, "me");
                args.extend(["--task", "me"]);
            }
            _ => {}
        }
        let result = run(&home, &args);
        assert_eq!(result.code, 2, "{mutation}: {}", result.err);
        assert!(path.exists(), "{mutation} 이 남의 티켓을 옮겼다");
        assert_eq!(ids_on_disk(&home), ids(&[COEXISTING_PREFIXED_ID]));
        assert!(result.err.contains(COEXISTING_PREFIXED_ID), "{mutation}: {}", result.err);
    }
}

#[test]
fn the_exact_id_still_moves_the_ticket() {
    let home = board();
    let path = seed_ticket(&home, COEXISTING_PREFIXED_ID);
    assert_eq!(run(&home, &["block", COEXISTING_PREFIXED_ID, "--reason", "r"]).code, 0);
    assert!(!path.exists());
    assert!(home.tickets().join(format!("blocked/{COEXISTING_PREFIXED_ID}-slug.md")).exists());
}

#[test]
fn a_ticket_absent_everywhere_is_still_a_plain_not_found() {
    let home = board();
    seed_ticket(&home, "T-9999");
    let result = run(&home, &["block", MISSING_LEGACY_ID, "--reason", "r"]);
    assert_eq!(result.code, 2);
    assert!(result.err.contains(MISSING_LEGACY_ID) && !result.err.contains("T-9999"), "{}", result.err);
}

/// `find_ticket` 의 읽기 쪽은 `show` 로 본다 — 접두만 맞는 ID 에 경고와 함께 다른 티켓을 보여 준다(재현된 위험).
#[test]
fn prefix_glob_first_match_is_the_reproduced_hazard() {
    let home = board();
    seed_ticket(&home, COEXISTING_PREFIXED_ID);
    let result = run(&home, &["show", MISSING_LEGACY_ID]);
    assert_eq!(result.code, 0, "{}", result.err);
    assert!(result.err.contains("정확 일치 티켓 없음"), "{}", result.err);
    assert!(result.out.contains(COEXISTING_PREFIXED_ID), "{}", result.out);
}

/// 쓰는 쪽 조회는 실재 후보를 안내에 싣고 미존재로 끝난다(`find_ticket_for_mutation`, 여기서는 `promote`).
#[test]
fn mutation_lookup_refuses_a_prefix_only_match() {
    let home = board();
    seed_ticket(&home, COEXISTING_PREFIXED_ID);
    let result = run(&home, &["promote", MISSING_LEGACY_ID]);
    assert_eq!(result.code, 2);
    assert!(result.err.contains(MISSING_LEGACY_ID) && result.err.contains(COEXISTING_PREFIXED_ID), "{}", result.err);
}

// ── 다른 PC, 바꿀 것이 없을 때, 같은 접두 ───────────────────────────────────

/// 한 PC 가 접두를 바꾸거나 합친 뒤, 다른 PC 가 같은 명령을 부르면 그 PC 의 기록과 task 의 접두가 따라간다.
#[cfg(unix)]
#[test]
fn another_pc_follows_a_prefix_change() {
    use crate::session_support::{SessionLab, PM_SESSION, TASK};
    for (tag, args, wanted) in [
        ("prefix-rename", &["rename", "pay", "mall", "--user-ack", "mall"][..], "T-mall-001"),
        ("prefix-merge", &["merge", "pay", "--into", "none"], "T-0003"),
        ("prefix-strip", &["strip", "pay"], "T-0001"),
    ] {
        for pulled in [false, true] {
            let case = format!("{tag} pulled={pulled}");
            let lab = SessionLab::new(&format!("{tag}-{pulled}"));
            // 합칠 대상에는 티켓이 남아 있어야 새 번호가 뒤에 붙는다.
            let moved = if tag == "prefix-merge" { &["reid", "T-0001=T-pay-001", "--user-ack", "pay"][..] } else { &["prefix", "rename", "none", "pay", "--user-ack", "pay"] };
            assert_eq!(lab.pm(None, &[&["board"], moved].concat()).run.unwrap().code, 0, "{case}");
            lab.add_remote();
            lab.open_pm();
            lab.pm(Some(PM_SESSION), &["config", "task", "prefix", TASK, "pay"]).ok();
            lab.assigned("developer", "T-pay-001");
            let other = lab.other_pc();
            let args = [&["board", "prefix"], args].concat();
            assert_eq!(lab.rename(&args).code, 0, "{case}");
            if pulled {
                lab.slots.git(&other.join(".project_manager/board"), &["pull", "-q", "--ff-only"]);
            }
            let run = lab.pm_at(&other, PM_SESSION, &args);
            assert!(run.code == 0 && run.out.ends_with("이 PC 의 기록을 맞췄다\n"), "{case}: {run:?}");
            for home in [&lab.home, &other] {
                let records = pm_infra::pool_store::read_records(&pm_infra::paths::home_at(home, None, None).unwrap()).unwrap();
                let work = &records.named(TASK, "developer").unwrap().work[0];
                assert_eq!((work.ticket.as_deref(), work.round.as_deref()), (Some(wanted), Some(format!("{wanted}/01-developer.md").as_str())), "{case}");
                assert_eq!(records.tasks.iter().find(|task| task.name == TASK).unwrap().prefix.as_deref(), (tag == "prefix-rename").then_some("mall"), "{case}");
                let mail = std::fs::read_to_string(home.join(".project_manager/.local/mail.jsonl")).unwrap();
                assert!(mail.contains(wanted) && !mail.contains("T-pay-"), "{case}: {mail}");
            }
            let again = lab.pm_at(&other, PM_SESSION, &args);
            assert!(again.code == 0 && again.out.ends_with("바꿀 것이 없다\n"), "{case}: {again:?}");
        }
    }
}

/// 바꿀 것이 없어도 앱이 읽는 꼴은 같다.
#[test]
fn nothing_to_change_is_also_json() {
    let home = board();
    seed_ticket(&home, "T-0001");
    for (args, said) in [
        (&["prefix", "rename", "ghost", "bar"][..], "접두 ghost 인 티켓이 없다. 바뀐 것 없음\n"),
        (&["prefix", "strip", "ghost"], "접두 ghost 인 티켓이 없다. 바뀐 것 없음\n"),
        (&["prefix", "merge", "ghost", "--into", "none"], "합칠 티켓이 없다. 바뀐 것 없음\n"),
        (&["prefix", "delete", "ghost"], "접두 ghost 는 티켓도 등록도 없다. 바뀐 것 없음\n"),
    ] {
        let plain = run(&home, args);
        assert_eq!((plain.code, plain.out.as_str()), (0, said));
        let json = run(&home, &[args, &["--dry-run", "--json"]].concat());
        let row = pm_pycompat::pyjson::loads(json.out.trim()).unwrap_or_else(|_| panic!("{json:?}"));
        assert_eq!(json.code, 0);
        assert!(json.out.starts_with(r#"{"changes": [], "touched": {"tickets": 0, "rounds": 0, "clusters": [], "places": 0, "files": 0}, "sessions": [], "editing": [], "kept": [], "approval": null, "command": "pm board prefix "#), "{}", json.out);
        assert_eq!(row.get("command").and_then(|value| value.as_str()), Some(format!("pm board {}", args.join(" ")).as_str()));
    }
}

/// 새 접두의 정본 표기가 지금 접두와 같으면 까닭을 말하고 멈춘다.
#[test]
fn the_same_prefix_in_another_case_is_refused() {
    let home = board();
    seed_ticket(&home, "T-foo-001");
    for args in [&["prefix", "rename", "foo", "FOO"][..], &["prefix", "rename", "FOO", "foo"]] {
        let result = run(&home, args);
        assert_eq!((result.code, result.err.as_str()), (1, "멈춤: 새 접두가 지금 접두와 같다: foo\n바뀐 것 없음\n"), "{args:?}");
    }
    assert_eq!(ids_on_disk(&home), ids(&["T-foo-001"]));
}
