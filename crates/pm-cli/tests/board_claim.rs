//! claim 과 `list` 의 정체성 시험 — Python `test_board_mine_view.py`(48), `test_board_identity.py`(8),
//! `test_board_claim_strict.py`(9), `test_board_concurrency.py`(4), `test_identity_args.py` 의 `f6_*`(12)·`t0929_*`(7) 를
//! 옮겼다. 명령 시험은 실제 실행 파일을 임시 홈에서 돌린다. 앞 티켓이 옮긴 순수 함수(`ticket_prefix` 등)의 시험은 그 함수를
//! 직접 부른다.

mod common;

use common::{has_key, load, map, opt, s, seq, set, Home, Run};
use pm_core::ticket_access::{area_owner_in_use, distinct_area_owners, ticket_area_owner, AreaRow, ViewInputs};
use pm_core::ticket_rules::{claimed_by_user, ticket_id_from_filename, ticket_prefix};
use pm_pycompat::pyyaml::Value;
use std::collections::BTreeSet;
use std::path::PathBuf;

fn ids_of(run: &Run) -> Vec<String> {
    assert_eq!(run.code, 0, "{run:?}");
    run.out
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with('[') && line.contains(']'))
        .map(|line| line.split_once(']').unwrap().1.split_whitespace().next().unwrap().to_string())
        .collect()
}

fn set_of(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|item| item.to_string()).collect()
}

// ── test_board_mine_view.py ──────────────────────────────────────────────

const AREAS: &str = "# Area Registry\n\n| repo | prefix | git | verify | owner | base | protected | area_owner |\n|---|---|---|---|---|---|---|---|\n| service-a | PAY | g:a | command: pytest -q | reg | develop | main | alice |\n| service-b | ACC | g:b | command: pytest -q | reg | develop | main | bob |\n";
const SOLO_AREAS: &str = "# Area Registry\n\n| repo | prefix | git | verify | owner | base | protected | area_owner |\n|---|---|---|---|---|---|---|---|\n| project_manager | project_manager | g:pm | command: pytest -q | reg | main | main | alice |\n";
const SHARED_REPO_AREAS: &str = "# Area Registry\n\n| repo | prefix | git | verify | owner | base | protected | area_owner |\n|---|---|---|---|---|---|---|---|\n| monorepo | PAY | g:m | command: pytest -q | reg | develop | main | alice |\n| monorepo | ACC | g:m | command: pytest -q | reg | develop | main | bob |\n";
const SOLO_TWO_AREA: &str = "# Area Registry\n\n| repo | prefix | git | verify | owner | base | protected | area_owner |\n|---|---|---|---|---|---|---|---|\n| service-a | PAY | g:a | command: pytest -q | reg | develop | main | alice |\n| service-b | ACC | g:b | command: pytest -q | reg | develop | main | alice |\n";
const EMPTY_OWNER_AREAS: &str = "# Area Registry\n\n| repo | prefix | git | verify | owner | base | protected | area_owner |\n|---|---|---|---|---|---|---|---|\n| service-a | PAY | g:a | command: pytest -q | reg | develop | main |  |\n| service-b | ACC | g:b | command: pytest -q | reg | develop | main |  |\n";

fn mine_home() -> Home {
    Home::inline("mine", None)
}

fn write_conf(h: &Home, pairs: &[(&str, &str)]) {
    let text: String = pairs.iter().map(|(key, value)| format!("{key}={value}\n")).collect();
    std::fs::write(h.pm_dir().join("local.conf"), text).unwrap();
}

fn write_areas(h: &Home, text: &str) {
    std::fs::write(h.pm_dir().join("areas.md"), text).unwrap();
}

/// 홈의 `areas.md` 행(없으면 빈 목록).
fn area_rows(h: &Home) -> Vec<AreaRow> {
    match std::fs::read_to_string(h.pm_dir().join("areas.md")) {
        Ok(text) => pm_core::areas_rules::parse_areas_text(&text).1,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => panic!("{error}"),
    }
}

fn area_owner_of(h: &Home, tid: &str) -> Option<String> {
    let rows = area_rows(h);
    let inputs = ViewInputs { areas: &rows, my_user: None, my_slot: None, area_owner_in_use: true, multi_user: false };
    ticket_area_owner(&inputs, tid)
}

fn mine_seed(h: &Home, tid: &str, status: &str, claimed_by: Option<&str>) -> PathBuf {
    let fm = map(vec![
        ("id", s(tid)), ("title", s("t")), ("status", s(status)), ("claimed_by", opt(claimed_by)),
        ("depends_on", seq(&[])), ("tags", seq(&[])),
    ]);
    let path = h.tickets().join(status).join(format!("{tid}-seed.md"));
    common::dump(&path, &fm, "# seed\n");
    path
}

fn mine_ids(h: &Home, args: &[&str], env: &[(&str, &str)]) -> Vec<String> {
    let mut argv = vec!["list"];
    argv.extend_from_slice(args);
    ids_of(&h.pm_env(&argv, env))
}

#[test]
fn ticket_prefix_extracts_namespace() {
    assert_eq!(ticket_prefix("T-PAY-001").as_deref(), Some("PAY"));
}

#[test]
fn ticket_prefix_numeric_prefix() {
    assert_eq!(ticket_prefix("T-P0-001").as_deref(), Some("P0"));
}

#[test]
fn ticket_prefix_family_scope_hyphen_prefix() {
    assert_eq!(ticket_prefix("T-service-a-001").as_deref(), Some("service-a"));
}

#[test]
fn ticket_prefix_numeric_only_prefix() {
    assert_eq!(ticket_prefix("T-123-001").as_deref(), Some("123"));
}

#[test]
fn ticket_prefix_legacy_vs_numeric_prefix_structural() {
    assert_eq!(ticket_prefix("T-0164"), None);
    assert_eq!(ticket_prefix("T-0001"), None);
    assert_eq!(ticket_prefix("T-123-001").as_deref(), Some("123"));
}

#[test]
fn ticket_prefix_legacy_id_is_none() {
    assert_eq!(ticket_prefix("T-0164"), None);
    assert_eq!(ticket_prefix(""), None);
}

#[test]
fn ticket_id_from_filename_prefixed() {
    assert_eq!(ticket_id_from_filename("T-PAY-001-결제모듈.md").as_deref(), Some("T-PAY-001"));
    assert_eq!(ticket_id_from_filename("T-P0-001-우선순위.md").as_deref(), Some("T-P0-001"));
    assert_eq!(ticket_id_from_filename("T-service-a-001-서비스.md").as_deref(), Some("T-service-a-001"));
}

#[test]
fn ticket_id_from_filename_legacy() {
    assert_eq!(ticket_id_from_filename("T-0036-foo.md").as_deref(), Some("T-0036"));
    assert_eq!(ticket_id_from_filename("not-a-ticket.md"), None);
}

#[test]
fn ticket_id_from_filename_slug_boundary() {
    let cases = [
        ("T-0683-3하네스.md", Some("T-0683")),
        ("T-0036-foo.md", Some("T-0036")),
        ("T-PAY-001-결제.md", Some("T-PAY-001")),
        ("T-P0-001-우선순위.md", Some("T-P0-001")),
        ("T-service-a-001-서비스.md", Some("T-service-a-001")),
        ("T-123-001-숫자-prefix.md", Some("T-123-001")),
        ("T-0683.md", Some("T-0683")),
        ("T-0683slug.md", None),
        ("T-PAY-001slug.md", None),
        ("T-0683.md.bak", None),
    ];
    for (filename, expected) in cases {
        assert_eq!(ticket_id_from_filename(filename).as_deref(), expected, "{filename}");
    }
}

#[test]
fn ticket_area_owner_via_prefix_to_repo() {
    let h = mine_home();
    write_areas(&h, AREAS);
    assert_eq!(area_owner_of(&h, "T-PAY-001").as_deref(), Some("alice"));
    assert_eq!(area_owner_of(&h, "T-ACC-007").as_deref(), Some("bob"));
}

#[test]
fn ticket_area_owner_unregistered_prefix_is_none() {
    let h = mine_home();
    write_areas(&h, AREAS);
    assert_eq!(area_owner_of(&h, "T-XYZ-001"), None);
}

#[test]
fn ticket_area_owner_legacy_id_multi_area_is_none() {
    let h = mine_home();
    write_areas(&h, AREAS);
    assert_eq!(area_owner_of(&h, "T-0164"), None);
}

#[test]
fn ticket_area_owner_solo_no_prefix_resolves_sole_area() {
    let h = mine_home();
    write_areas(&h, SOLO_AREAS);
    assert_eq!(area_owner_of(&h, "T-0162").as_deref(), Some("alice"));
}

#[test]
fn ticket_area_owner_prefix_ticket_not_intercepted_by_sole_area() {
    let h = mine_home();
    write_areas(&h, SOLO_AREAS);
    assert_eq!(area_owner_of(&h, "T-project_manager-001").as_deref(), Some("alice"));
    assert_eq!(area_owner_of(&h, "T-PAY-001"), None);
}

#[test]
fn ticket_area_owner_shared_repo_resolves_per_prefix() {
    let h = mine_home();
    write_areas(&h, SHARED_REPO_AREAS);
    assert_eq!(area_owner_of(&h, "T-PAY-001").as_deref(), Some("alice"));
    assert_eq!(area_owner_of(&h, "T-ACC-001").as_deref(), Some("bob"));
}

#[test]
fn mine_shared_repo_filters_by_correct_area_owner() {
    let h = mine_home();
    write_conf(&h, &[("identity.user", "bob"), ("session", "pm-1")]);
    write_areas(&h, SHARED_REPO_AREAS);
    mine_seed(&h, "T-PAY-001", "open", None);
    mine_seed(&h, "T-ACC-001", "open", None);
    assert_eq!(mine_ids(&h, &["--mine"], &[]), ["T-ACC-001"]);
}

#[test]
fn claimed_by_user_rsplit() {
    assert_eq!(claimed_by_user("alice/project_manager_1").as_deref(), Some("alice"));
    assert_eq!(claimed_by_user("alice@example.com/pm-1").as_deref(), Some("alice@example.com"));
}

#[test]
fn claimed_by_user_rsplit_handles_slash_in_user() {
    assert_eq!(claimed_by_user("a/b/slot").as_deref(), Some("a/b"));
}

#[test]
fn claimed_by_user_slot_only_is_none() {
    assert_eq!(claimed_by_user("pm-1"), None);
}

#[test]
fn claimed_by_user_empty_is_none() {
    // Python 의 None 입력은 Rust 서명(`&str`)에 없다. 머리말의 null 은 부르는 쪽(`str_or_empty`)이 빈 글로 바꾼다.
    assert_eq!(claimed_by_user(""), None);
    assert_eq!(pm_core::ticket_access::str_or_empty(&map(vec![("claimed_by", Value::Null)]), "claimed_by").unwrap(), "");
}

#[test]
fn mine_includes_my_area_open() {
    let h = mine_home();
    write_conf(&h, &[("identity.user", "alice"), ("session", "pm-1")]);
    write_areas(&h, AREAS);
    mine_seed(&h, "T-PAY-001", "open", None);
    mine_seed(&h, "T-ACC-001", "open", None);
    assert_eq!(mine_ids(&h, &["--mine"], &[]), ["T-PAY-001"]);
}

#[test]
fn mine_includes_numeric_prefix_area_open() {
    let h = mine_home();
    write_areas(&h, "# Area Registry\n\n| repo | prefix | git | verify | owner | base | protected | area_owner |\n|---|---|---|---|---|---|---|---|\n| platform0 | P0 | g:p0 | command: pytest -q | reg | develop | main | alice |\n");
    write_conf(&h, &[("identity.user", "alice"), ("session", "pm-1")]);
    mine_seed(&h, "T-P0-001", "open", None);
    assert_eq!(mine_ids(&h, &["--mine"], &[]), ["T-P0-001"]);
}

#[test]
fn mine_includes_numeric_only_prefix_area_open() {
    let h = mine_home();
    write_areas(&h, "# Area Registry\n\n| repo | prefix | git | verify | owner | base | protected | area_owner |\n|---|---|---|---|---|---|---|---|\n| svc123 | 123 | g:123 | command: pytest -q | reg | develop | main | alice |\n");
    write_conf(&h, &[("identity.user", "alice"), ("session", "pm-1")]);
    assert_eq!(area_owner_of(&h, "T-123-001").as_deref(), Some("alice"));
    mine_seed(&h, "T-123-001", "open", None);
    assert_eq!(mine_ids(&h, &["--mine"], &[]), ["T-123-001"]);
}

#[test]
fn mine_excludes_other_area_open() {
    let h = mine_home();
    write_conf(&h, &[("identity.user", "bob"), ("session", "pm-1")]);
    write_areas(&h, AREAS);
    mine_seed(&h, "T-PAY-001", "open", None);
    mine_seed(&h, "T-ACC-001", "open", None);
    assert_eq!(mine_ids(&h, &["--mine"], &[]), ["T-ACC-001"]);
}

#[test]
fn mine_area_open_only_for_open_status() {
    let h = mine_home();
    write_conf(&h, &[("identity.user", "alice"), ("session", "pm-1")]);
    write_areas(&h, AREAS);
    mine_seed(&h, "T-PAY-001", "open", None);
    mine_seed(&h, "T-PAY-002", "done", None);
    assert_eq!(mine_ids(&h, &["--mine"], &[]), ["T-PAY-001"]);
}

#[test]
fn mine_includes_my_claim_any_status() {
    let h = mine_home();
    write_conf(&h, &[("identity.user", "alice"), ("session", "pm-1")]);
    write_areas(&h, AREAS);
    mine_seed(&h, "T-ACC-005", "claimed", Some("alice/pm-1"));
    mine_seed(&h, "T-ACC-006", "done", Some("alice/pm-1"));
    let ids: BTreeSet<String> = mine_ids(&h, &["--mine", "--status", "all"], &[]).into_iter().collect();
    assert_eq!(ids, set_of(&["T-ACC-005", "T-ACC-006"]));
}

#[test]
fn mine_excludes_others_claim() {
    let h = mine_home();
    write_conf(&h, &[("identity.user", "alice"), ("session", "pm-1")]);
    write_areas(&h, AREAS);
    mine_seed(&h, "T-ACC-005", "claimed", Some("bob/pm-2"));
    assert!(mine_ids(&h, &["--mine"], &[]).is_empty());
}

#[test]
fn mine_claim_uses_rsplit_user() {
    let h = mine_home();
    write_conf(&h, &[("identity.user", "alice@example.com"), ("session", "project_manager_1")]);
    write_areas(&h, AREAS);
    mine_seed(&h, "T-ACC-009", "claimed", Some("alice@example.com/project_manager_1"));
    assert_eq!(mine_ids(&h, &["--mine"], &[]), ["T-ACC-009"]);
}

#[test]
fn mine_solo_git_email_legacy_slot_only_included() {
    let h = mine_home();
    h.tmp.set_git_email("solo@example.com");
    write_conf(&h, &[]);
    mine_seed(&h, "T-ACC-005", "claimed", Some("pm-1"));
    assert_eq!(mine_ids(&h, &["--mine"], &[("PM_SESSION_NAME", "pm-1")]), ["T-ACC-005"]);
}

#[test]
fn mine_multiuser_legacy_slot_only_excluded() {
    let h = mine_home();
    h.tmp.set_git_email("alice");
    write_conf(&h, &[("session", "pm-1")]);
    mine_seed(&h, "T-ACC-004", "claimed", Some("alice/pm-1"));
    mine_seed(&h, "T-ACC-005", "claimed", Some("pm-1"));
    mine_seed(&h, "T-ACC-006", "claimed", Some("bob/pm-2"));
    let ids = mine_ids(&h, &["--mine"], &[]);
    assert!(ids.contains(&"T-ACC-004".into()));
    assert!(!ids.contains(&"T-ACC-005".into()));
    assert!(!ids.contains(&"T-ACC-006".into()));
}

#[test]
fn mine_legacy_slot_only_claim_other_slot_excluded() {
    let h = mine_home();
    write_conf(&h, &[("identity.user", "alice"), ("session", "pm-1")]);
    write_areas(&h, AREAS);
    mine_seed(&h, "T-ACC-005", "claimed", Some("pm-2"));
    assert!(mine_ids(&h, &["--mine"], &[]).is_empty());
}

#[test]
fn mine_is_union_of_area_open_and_my_claim() {
    let h = mine_home();
    write_conf(&h, &[("identity.user", "alice"), ("session", "pm-1")]);
    write_areas(&h, AREAS);
    mine_seed(&h, "T-PAY-001", "open", None);
    mine_seed(&h, "T-ACC-005", "claimed", Some("alice/pm-1"));
    mine_seed(&h, "T-ACC-001", "open", None);
    let ids: BTreeSet<String> = mine_ids(&h, &["--mine"], &[]).into_iter().collect();
    assert_eq!(ids, set_of(&["T-PAY-001", "T-ACC-005"]));
}

#[test]
fn mine_solo_user_none_not_empty() {
    let h = mine_home();
    write_conf(&h, &[]);
    mine_seed(&h, "T-0001", "open", None);
    mine_seed(&h, "T-0002", "open", None);
    mine_seed(&h, "T-0003", "claimed", Some("pm-1"));
    mine_seed(&h, "T-0004", "claimed", Some("other"));
    let ids: BTreeSet<String> = mine_ids(&h, &["--mine"], &[("PM_SESSION_NAME", "pm-1")]).into_iter().collect();
    assert_eq!(ids, set_of(&["T-0001", "T-0002", "T-0003"]));
}

#[test]
fn mine_solo_includes_all_open() {
    let h = mine_home();
    write_conf(&h, &[("session", "pm-1")]);
    write_areas(&h, SOLO_TWO_AREA);
    mine_seed(&h, "T-PAY-001", "open", None);
    mine_seed(&h, "T-ACC-001", "open", None);
    let ids: BTreeSet<String> = mine_ids(&h, &["--mine"], &[]).into_iter().collect();
    assert_eq!(ids, set_of(&["T-PAY-001", "T-ACC-001"]));
}

#[test]
fn distinct_area_owners_counts_multiplicity() {
    let h = mine_home();
    write_areas(&h, AREAS);
    assert_eq!(distinct_area_owners(&area_rows(&h)), 2);
    write_areas(&h, SOLO_TWO_AREA);
    assert_eq!(distinct_area_owners(&area_rows(&h)), 1);
    std::fs::remove_file(h.pm_dir().join("areas.md")).unwrap();
    assert_eq!(distinct_area_owners(&area_rows(&h)), 0);
}

#[test]
fn mine_solo_claim_matches_my_slot() {
    let h = mine_home();
    write_conf(&h, &[]);
    mine_seed(&h, "T-0003", "claimed", Some("pm-1"));
    mine_seed(&h, "T-0004", "done", Some("pm-2"));
    assert_eq!(mine_ids(&h, &["--mine"], &[("PM_SESSION_NAME", "pm-1")]), ["T-0003"]);
}

#[test]
fn mine_no_identity_excludes_others_user_slot_claim() {
    let h = mine_home();
    write_conf(&h, &[("session", "pm-1")]);
    mine_seed(&h, "T-0004", "claimed", Some("bob/pm-2"));
    mine_seed(&h, "T-0005", "done", Some("carol/pm-3"));
    assert!(mine_ids(&h, &["--mine"], &[]).is_empty());
}

#[test]
fn area_owner_in_use_helper() {
    let h = mine_home();
    write_areas(&h, AREAS);
    assert!(area_owner_in_use(&area_rows(&h)));
}

#[test]
fn area_owner_in_use_no_registry() {
    let h = mine_home();
    assert!(!area_owner_in_use(&area_rows(&h)));
}

#[test]
fn area_owner_in_use_all_empty() {
    let h = mine_home();
    write_areas(&h, EMPTY_OWNER_AREAS);
    assert!(!area_owner_in_use(&area_rows(&h)));
}

#[test]
fn mine_solo_user_known_but_no_registry_not_empty() {
    let h = mine_home();
    h.tmp.set_git_email("solo@example.com");
    write_conf(&h, &[("session", "pm-1")]);
    mine_seed(&h, "T-0001", "open", None);
    mine_seed(&h, "T-0002", "open", None);
    mine_seed(&h, "T-0003", "claimed", Some("solo@example.com/pm-1"));
    mine_seed(&h, "T-0004", "claimed", Some("pm-2"));
    let ids: BTreeSet<String> = mine_ids(&h, &["--mine"], &[]).into_iter().collect();
    assert_eq!(ids, set_of(&["T-0001", "T-0002", "T-0003"]));
}

#[test]
fn mine_user_known_area_owner_in_use_filters_to_my_areas() {
    let h = mine_home();
    h.tmp.set_git_email("carol");
    write_conf(&h, &[("session", "pm-1")]);
    write_areas(&h, AREAS);
    mine_seed(&h, "T-PAY-001", "open", None);
    mine_seed(&h, "T-ACC-001", "open", None);
    assert!(mine_ids(&h, &["--mine"], &[]).is_empty());
}

#[test]
fn mine_user_with_owned_area_still_filters() {
    let h = mine_home();
    h.tmp.set_git_email("alice");
    write_conf(&h, &[("session", "pm-1")]);
    write_areas(&h, AREAS);
    mine_seed(&h, "T-PAY-001", "open", None);
    mine_seed(&h, "T-ACC-001", "open", None);
    assert_eq!(mine_ids(&h, &["--mine"], &[]), ["T-PAY-001"]);
}

#[test]
fn mine_solo_no_prefix_open_included_when_migrated() {
    let h = mine_home();
    h.tmp.set_git_email("alice");
    write_conf(&h, &[("session", "project_manager_1")]);
    write_areas(&h, SOLO_AREAS);
    mine_seed(&h, "T-0162", "open", None);
    mine_seed(&h, "T-0163", "open", None);
    let ids: BTreeSet<String> = mine_ids(&h, &["--mine"], &[]).into_iter().collect();
    assert_eq!(ids, set_of(&["T-0162", "T-0163"]));
}

#[test]
fn mine_all_area_owner_empty_degrades_to_all_open() {
    let h = mine_home();
    write_areas(&h, EMPTY_OWNER_AREAS);
    h.tmp.set_git_email("alice");
    write_conf(&h, &[("session", "pm-1")]);
    mine_seed(&h, "T-PAY-001", "open", None);
    mine_seed(&h, "T-ACC-001", "open", None);
    let ids: BTreeSet<String> = mine_ids(&h, &["--mine"], &[]).into_iter().collect();
    assert_eq!(ids, set_of(&["T-PAY-001", "T-ACC-001"]));
}

#[test]
fn list_all_unchanged() {
    let h = mine_home();
    write_conf(&h, &[("identity.user", "alice"), ("session", "pm-1")]);
    write_areas(&h, AREAS);
    mine_seed(&h, "T-PAY-001", "open", None);
    mine_seed(&h, "T-ACC-001", "open", None);
    mine_seed(&h, "T-ACC-005", "claimed", Some("bob/pm-2"));
    mine_seed(&h, "T-ACC-006", "done", Some("bob/pm-2"));
    let ids: BTreeSet<String> = mine_ids(&h, &["--all"], &[]).into_iter().collect();
    assert_eq!(ids, set_of(&["T-PAY-001", "T-ACC-001", "T-ACC-005"]));
}

#[test]
fn list_all_status_all_includes_done() {
    let h = mine_home();
    write_conf(&h, &[("identity.user", "alice"), ("session", "pm-1")]);
    write_areas(&h, AREAS);
    mine_seed(&h, "T-PAY-001", "open", None);
    mine_seed(&h, "T-ACC-006", "done", Some("bob/pm-2"));
    let ids: BTreeSet<String> = mine_ids(&h, &["--all", "--status", "all"], &[]).into_iter().collect();
    assert_eq!(ids, set_of(&["T-PAY-001", "T-ACC-006"]));
}

#[test]
fn list_all_does_not_resolve_identity() {
    // Python 은 `user_name` 을 터지는 대역으로 바꾼다. 여기서는 사용자 이름 조회가 읽으면 멈추는 구표기 키(`user=`)를 둔다:
    // `--mine` 은 그 조회로 멈추고 `--all` 은 지나간다.
    let h = mine_home();
    write_conf(&h, &[("user", "alice")]);
    mine_seed(&h, "T-0001", "open", None);
    assert_eq!(mine_ids(&h, &["--all"], &[]), ["T-0001"]);
    assert_ne!(h.pm(&["list", "--mine"]).code, 0, "조회 경로가 사용자 이름을 읽지 않으면 이 시험의 대역이 무효다");
}

// ── test_board_identity.py ───────────────────────────────────────────────

const IDENTITY_TASK: &str = "pm-1";

fn identity_home() -> Home {
    let h = Home::inline("ident", None);
    h.product_slot("binding", 1, IDENTITY_TASK);
    h
}

fn identity_seed_open(h: &Home) -> PathBuf {
    let fm = map(vec![("id", s("T-0001")), ("title", s("seed")), ("status", s("open")), ("claimed_by", Value::Null), ("depends_on", seq(&[]))]);
    let path = h.tickets().join("open/T-0001-seed.md");
    common::dump(&path, &fm, "# seed\n");
    path
}

fn identity_run(h: &Home, args: &[&str]) -> Run {
    h.pm_env(args, &[("PM_SESSION_NAME", IDENTITY_TASK)])
}

fn identity_claim(h: &Home) {
    let run = identity_run(h, &["claim", "T-0001", "--task", IDENTITY_TASK]);
    assert_eq!(run.code, 0, "{run:?}");
}

fn write_user(h: &Home, user: &str) {
    std::fs::write(h.pm_dir().join("local.conf"), format!("identity.user={user}\n")).unwrap();
}

#[test]
fn cmd_claim_sets_claimed_by_user_slot() {
    let h = identity_home();
    write_user(&h, "alice");
    identity_seed_open(&h);
    identity_claim(&h);
    let (fm, _) = load(&h.at("T-0001", "claimed"));
    assert_eq!(fm.get("claimed_by"), Some(&s("alice/pm-1")));
}

#[test]
fn cmd_claim_slot_alone_without_repo_fails_loud() {
    let h = identity_home();
    let path = identity_seed_open(&h);
    let before = std::fs::read(&path).unwrap();
    let run = identity_run(&h, &["claim", "T-0001", "--slot", "3", "--user", "bob", "--task", IDENTITY_TASK]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.err.contains("--repo"), "{}", run.err);
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn claimed_block_unblock_round_trip_preserves_identity() {
    let h = identity_home();
    write_user(&h, "alice");
    identity_seed_open(&h);
    identity_claim(&h);
    let (before, _) = load(&h.at("T-0001", "claimed"));
    let (claimed_by, claimed_at) = (before.get("claimed_by").cloned(), before.get("claimed_at").cloned());
    assert_eq!(identity_run(&h, &["block", "T-0001", "--reason", "테스트 차단"]).code, 0);
    let (blocked, _) = load(&h.at("T-0001", "blocked"));
    assert_eq!(blocked.get("claimed_by").cloned(), claimed_by);
    assert_eq!(blocked.get("claimed_at").cloned(), claimed_at);
    assert_eq!(identity_run(&h, &["unblock", "T-0001"]).code, 0);
    let (after, _) = load(&h.at("T-0001", "claimed"));
    assert_eq!(after.get("claimed_by").cloned(), claimed_by);
    assert_eq!(after.get("claimed_at").cloned(), claimed_at);
    assert!(h.find("T-0001", "open").is_none());
}

#[test]
fn open_block_unblock_round_trip_unchanged() {
    let h = identity_home();
    identity_seed_open(&h);
    assert_eq!(identity_run(&h, &["block", "T-0001", "--reason", "테스트 차단"]).code, 0);
    let (blocked, _) = load(&h.at("T-0001", "blocked"));
    assert_eq!(blocked.get("claimed_by"), Some(&Value::Null));
    assert_eq!(identity_run(&h, &["unblock", "T-0001"]).code, 0);
    let (after, _) = load(&h.at("T-0001", "open"));
    assert_eq!(after.get("claimed_by"), Some(&Value::Null));
    assert!(matches!(after.get("claimed_at"), None | Some(Value::Null)));
}

#[test]
fn open_block_unblock_round_trip_is_idempotent_twice() {
    let h = identity_home();
    identity_seed_open(&h);
    for _ in 0..2 {
        assert_eq!(identity_run(&h, &["block", "T-0001", "--reason", "테스트 차단"]).code, 0);
        assert_eq!(identity_run(&h, &["unblock", "T-0001"]).code, 0);
    }
    let (fm, _) = load(&h.at("T-0001", "open"));
    assert_eq!(fm.get("claimed_by"), Some(&Value::Null));
}

#[test]
fn claimed_block_unblock_round_trip_is_idempotent_twice() {
    let h = identity_home();
    write_user(&h, "alice");
    identity_seed_open(&h);
    identity_claim(&h);
    for _ in 0..2 {
        assert_eq!(identity_run(&h, &["block", "T-0001", "--reason", "테스트 차단"]).code, 0);
        assert_eq!(identity_run(&h, &["unblock", "T-0001"]).code, 0);
    }
    let (fm, _) = load(&h.at("T-0001", "claimed"));
    assert_eq!(fm.get("claimed_by"), Some(&s("alice/pm-1")));
}

#[test]
fn blocked_with_claimed_by_stays_visible_in_default_and_mine_views() {
    let h = identity_home();
    write_user(&h, "alice");
    identity_seed_open(&h);
    identity_claim(&h);
    assert_eq!(identity_run(&h, &["block", "T-0001", "--reason", "테스트 차단"]).code, 0);
    let default_view = identity_run(&h, &["list"]);
    assert_eq!(default_view.code, 0);
    assert!(default_view.out.contains("T-0001"), "{}", default_view.out);
    let mine = identity_run(&h, &["list", "--mine"]);
    assert_eq!(mine.code, 0);
    assert!(mine.out.contains("T-0001"), "{}", mine.out);
}

#[test]
fn t0962_slot_selector_without_task_is_refused() {
    // 매개변수 가운데 이 티켓의 하위 명령은 `claim` 뿐이다(new·cluster new·regression·live-test 는 그 티켓이 옮긴다).
    for (form, extra) in [("repo-alone", &["--repo", "proj"][..]), ("repo-slot", &["--repo", "proj", "--slot", "1"][..])] {
        let h = identity_home();
        let slot = h.root.join("work/proj_1");
        std::fs::create_dir_all(&slot).unwrap();
        h.git(&slot, &["init", "-q", "-b", "main"]);
        h.git(&slot, &["commit", "-q", "--allow-empty", "-m", "proj fixture"]);
        h.write_leases(r#"{"leases": [{"slot": "work/proj_1", "repo": "proj", "session": "mytask", "state": "leased", "role": "work"}], "tasks": [{"name": "mytask"}]}"#);
        identity_seed_open(&h);
        let before = common_tree(&h.tickets());
        let mut argv = vec!["claim", "T-0001"];
        argv.extend_from_slice(extra);
        let run = identity_run(&h, &argv);
        assert_eq!(run.code, 1, "{form}: {run:?}");
        assert!(run.err.contains("위치 인자") && run.err.contains("--task"), "{form}: {}", run.err);
        if form == "repo-slot" {
            assert!(run.err.contains("--repo proj --slot 1"), "{}", run.err);
        }
        assert_eq!(common_tree(&h.tickets()), before, "{form}");
    }
}

/// 폴더 아래 파일의 (상대 경로, 바이트).
fn common_tree(dir: &std::path::Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    let mut found = std::collections::BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else { continue };
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                found.insert(path.strip_prefix(dir).unwrap().to_string_lossy().replace('\\', "/"), std::fs::read(&path).unwrap());
            }
        }
    }
    found
}

// ── test_board_claim_strict.py ───────────────────────────────────────────

const STRICT_TASK: &str = "binding-task";
const STRICT_TEMPLATE: &str = "---\nid: T-NNNN\ntitle: <제목>\nstatus: open\ncreated_by:\nclaimed_by:\nclaimed_at:\ncompleted_at:\ndepends_on: []\nblocks: []\ntouches: []\nestimate: small\ntags: []\n---\n\n# T-NNNN — 제목\n\n## 목표\n실제 목표 문장이다.\n";

fn strict_ticket_text(tid: &str, status: &str) -> String {
    format!("---\nid: {tid}\ntitle: t\nstatus: {status}\nclaimed_by: null\nclaimed_at: null\ncompleted_at: null\ndepends_on: []\nblocks: []\ntouches: []\nestimate: small\ntags: []\n---\n\n# {tid} — t\n\n## 목표\nx\n\n## 완료 조건 (Definition of Done)\n- [x] 구현\n")
}

fn strict_home() -> Home {
    let h = Home::empty("strict", Some("me"));
    h.product_slot("binding", 1, STRICT_TASK);
    h
}

/// `_make_board_git` — 배포된 board(루트 파일 둘, 추적 `notes.md`)와 bare 원격.
fn strict_board_git(h: &Home) -> PathBuf {
    let board = h.board_root.clone();
    for status in ["open", "claimed", "blocked", "done"] {
        std::fs::create_dir_all(board.join("tickets").join(status)).unwrap();
    }
    std::fs::write(board.join("tickets/open/T-0001-t.md"), strict_ticket_text("T-0001", "open")).unwrap();
    std::fs::write(board.join("tickets/_template.md"), STRICT_TEMPLATE).unwrap();
    std::fs::write(board.join("areas.md"), "# Area Registry\n").unwrap();
    std::fs::write(board.join("notes.md"), "original\n").unwrap();
    std::fs::write(board.join(".gitattributes"), pm_core::board_git_rules::gitattributes_block()).unwrap();
    std::fs::write(board.join(".gitignore"), "tickets/.drafts/\n").unwrap();
    let bare = h.remote();
    h.git(&h.tmp.0, &["init", "--bare", "-q", "-b", "main", bare.to_str().unwrap()]);
    h.git(&board, &["init", "-q", "-b", "main"]);
    h.git(&board, &["remote", "add", "origin", bare.to_str().unwrap()]);
    h.git(&board, &["add", "-A"]);
    h.git(&board, &["commit", "-qm", "board init"]);
    h.git(&board, &["push", "-q", "-u", "origin", "main"]);
    board
}

fn strict_seed_open(h: &Home, tid: &str) -> PathBuf {
    for status in ["open", "claimed", "blocked", "done"] {
        std::fs::create_dir_all(h.tickets().join(status)).unwrap();
    }
    let path = h.tickets().join("open").join(format!("{tid}-t.md"));
    std::fs::write(&path, strict_ticket_text(tid, "open")).unwrap();
    path
}

fn init_code_git(h: &Home, root: &std::path::Path, seed_text: &str) -> String {
    std::fs::create_dir_all(root).unwrap();
    std::fs::write(root.join("seed.txt"), seed_text).unwrap();
    h.git(root, &["init", "-q", "-b", "main"]);
    h.git(root, &["add", "-A"]);
    h.git(root, &["commit", "-qm", "seed"]);
    h.git(root, &["rev-parse", "HEAD"]).trim().to_string()
}

fn head_files(h: &Home, board: &std::path::Path) -> BTreeSet<String> {
    h.git(board, &["show", "--no-renames", "--name-only", "--format=", "-z", "HEAD"])
        .split('\0')
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(str::to_string)
        .collect()
}

fn porcelain(h: &Home, board: &std::path::Path) -> std::collections::BTreeMap<String, String> {
    h.git(board, &["status", "--porcelain"])
        .lines()
        .filter(|line| line.len() >= 4)
        .map(|line| (line[3..].trim().trim_matches('"').to_string(), line[..2].to_string()))
        .collect()
}

fn seed_dirty_three(h: &Home, board: &std::path::Path) -> Vec<(&'static str, &'static str)> {
    let staged = board.join("tickets/open/T-0003-staged.md");
    std::fs::write(&staged, strict_ticket_text("T-0003", "open")).unwrap();
    h.git(board, &["add", "--", staged.to_str().unwrap()]);
    std::fs::write(board.join("notes.md"), "original\nunstaged edit\n").unwrap();
    std::fs::write(board.join("tickets/open/T-0004-untracked.md"), strict_ticket_text("T-0004", "open")).unwrap();
    vec![("tickets/open/T-0003-staged.md", "A "), ("notes.md", " M"), ("tickets/open/T-0004-untracked.md", "??")]
}

fn strict_claim(h: &Home, tid: &str) -> Run {
    h.pm(&["claim", tid, "--task", STRICT_TASK, "--user", "me"])
}

#[test]
fn best_effort_transitions_commit_only_their_paths() {
    for mutation in ["complete", "block", "unclaim", "unblock"] {
        let h = strict_home();
        let board = strict_board_git(&h);
        match mutation {
            "complete" | "unclaim" => assert_eq!(strict_claim(&h, "T-0001").code, 0),
            "unblock" => assert_eq!(h.pm(&["block", "T-0001", "--reason", "r"]).code, 0),
            _ => {}
        }
        let dirty = seed_dirty_three(&h, &board);
        let (run, expected) = match mutation {
            "complete" => (
                h.pm(&["complete", "T-0001", "--tests-pass", "--allow-missing-log", "--task", STRICT_TASK]),
                ["tickets/claimed/T-0001-t.md", "tickets/done/T-0001-t.md"],
            ),
            "block" => (h.pm(&["block", "T-0001", "--reason", "r"]), ["tickets/open/T-0001-t.md", "tickets/blocked/T-0001-t.md"]),
            "unclaim" => (h.pm(&["unclaim", "T-0001", "--task", STRICT_TASK]), ["tickets/claimed/T-0001-t.md", "tickets/open/T-0001-t.md"]),
            _ => (h.pm(&["unblock", "T-0001"]), ["tickets/blocked/T-0001-t.md", "tickets/open/T-0001-t.md"]),
        };
        assert_eq!(run.code, 0, "{mutation}: {run:?}");
        assert_eq!(head_files(&h, &board), set_of(&expected), "{mutation}");
        let after = porcelain(&h, &board);
        for (path, code) in dirty {
            assert_eq!(after.get(path).map(String::as_str), Some(code), "{mutation}: {path}");
        }
        assert!(board.join("tickets/_template.md").exists());
    }
}

/// 이 시험 프로세스가 board git 잠금을 쥔 채 `pm board claim` 을 띄운다. 쥐고 있는 동안 claim 은 원격·티켓·대시보드 어느 것도
/// 건드리지 못하고(트랜잭션 전체가 잠금 안), 놓으면 끝난다. 끝난 뒤 잠금은 다시 비어 있다.
#[test]
fn claim_transaction_runs_inside_board_git_lock() {
    let h = strict_home();
    let board = strict_board_git(&h);
    let engine_home = h.engine_home();
    let env = path_env();
    let remote_before = h.git(&h.remote(), &["rev-parse", "main"]);
    let (held_tx, held_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let holder = std::thread::spawn(move || {
        pm_infra::board_git::board_git_lock(&engine_home, &env, || {
            held_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            Ok(())
        })
        .unwrap();
    });
    held_rx.recv().unwrap();
    let mut child = common::hermetic(env!("CARGO_BIN_EXE_pm"), &h.tmp)
        .arg("--home").arg(&h.root).args(["board", "claim", "T-0001", "--task", STRICT_TASK, "--user", "me"])
        .current_dir(&h.root)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(LOCK_PROBE);
    let waiting = child.try_wait().unwrap().is_none();
    let untouched = board.join("tickets/open/T-0001-t.md").exists() && !h.pm_dir().join("wiki/board.md").exists();
    let remote_same = h.git(&h.remote(), &["rev-parse", "main"]) == remote_before;
    release_tx.send(()).unwrap();
    holder.join().unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(waiting, "board git 잠금을 쥐었는데 claim 이 끝났다 — 트랜잭션 밖에서 도는 구간");
    assert!(untouched && remote_same, "잠금을 쥔 동안 claim 이 티켓·대시보드·원격을 건드렸다");
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(board.join("tickets/claimed/T-0001-t.md").exists());
    pm_infra::board_git::board_git_lock(&h.engine_home(), &path_env(), || Ok(())).unwrap();
}

/// git 을 찾는 데 쓰는 변수만 담은 환경(잠금 함수가 board git 사용 여부를 git 유무로 가른다).
fn path_env() -> pm_infra::env::Env {
    pm_infra::env::Env::from_pairs(["PATH", "PATHEXT"].iter().filter_map(|name| std::env::var_os(name).map(|value| (*name, value))))
}

/// 잠금을 쥐고 다른 프로세스가 기다리는지 보는 시간.
const LOCK_PROBE: std::time::Duration = std::time::Duration::from_millis(1500);

#[test]
fn claim_anchor_task_shape_stamps_the_slot_worktree_head() {
    let h = strict_home();
    let slot_head = init_code_git(&h, &h.root.join("work/proj_1"), "slot\n");
    let repo_head = init_code_git(&h, &h.root, "home\n");
    assert_ne!(repo_head, slot_head);
    h.write_leases(r#"{"leases": [{"slot": "work/proj_1", "repo": "proj", "session": "mytask", "state": "leased"}]}"#);
    strict_seed_open(&h, "T-9010");
    let run = h.pm(&["claim", "T-9010", "--task", "mytask", "--user", "me"]);
    assert_eq!(run.code, 0, "{run:?}");
    let (fm, _) = load(&h.tickets().join("claimed/T-9010-t.md"));
    assert_eq!(fm.get("claimed_rev"), Some(&s(&slot_head)));
}

#[test]
fn claim_stamps_the_claim_time_code_tree_head() {
    let h = strict_home();
    init_code_git(&h, &h.root, "home\n");
    let expected = h.git(&h.root.join("work/binding_1"), &["rev-parse", "HEAD"]).trim().to_string();
    strict_seed_open(&h, "T-9013");
    assert_eq!(strict_claim(&h, "T-9013").code, 0);
    let (fm, _) = load(&h.tickets().join("claimed/T-9013-t.md"));
    assert_eq!(fm.get("claimed_rev"), Some(&s(&expected)));
    let Value::Map(entries) = &fm else { panic!() };
    let keys: Vec<&str> = entries.iter().map(|(key, _)| key.as_str().unwrap()).collect();
    let at = keys.iter().position(|key| *key == "claimed_at").unwrap();
    assert_eq!(keys[at + 1], "claimed_rev");
}

#[test]
fn unclaim_clears_the_claimed_rev_anchor() {
    let h = strict_home();
    init_code_git(&h, &h.root, "home\n");
    let task_head = h.git(&h.root.join("work/binding_1"), &["rev-parse", "HEAD"]).trim().to_string();
    strict_seed_open(&h, "T-9016");
    assert_eq!(strict_claim(&h, "T-9016").code, 0);
    let (fm, _) = load(&h.tickets().join("claimed/T-9016-t.md"));
    assert_eq!(fm.get("claimed_rev"), Some(&s(&task_head)));
    assert_eq!(h.pm(&["unclaim", "T-9016", "--task", STRICT_TASK]).code, 0);
    let (fm, _) = load(&h.tickets().join("open/T-9016-t.md"));
    assert!(!has_key(&fm, "claimed_rev"));
}

#[test]
fn reclaim_without_git_pops_a_stale_claimed_rev_from_a_reused_ticket() {
    // Python 은 HEAD 읽기 함수를 빈 값 대역으로 바꾼다. 여기서는 task 폴더의 `.git` 을 잠시 옮겨 HEAD 를 읽을 수 없게 한다.
    let h = strict_home();
    let path = strict_seed_open(&h, "T-9017");
    let (mut fm, body) = load(&path);
    set(&mut fm, "claimed_rev", s(&"a".repeat(40)));
    common::dump(&path, &fm, &body);
    let before = std::fs::read(&path).unwrap();
    let slot = h.root.join("work/binding_1");
    std::fs::rename(slot.join(".git"), slot.join(".git-off")).unwrap();
    let run = strict_claim(&h, "T-9017");
    std::fs::rename(slot.join(".git-off"), slot.join(".git")).unwrap();
    assert_ne!(run.code, 0, "{run:?}");
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(strict_claim(&h, "T-9017").code, 0);
    let (fm, _) = load(&h.tickets().join("claimed/T-9017-t.md"));
    let head = h.git(&slot, &["rev-parse", "HEAD"]).trim().to_string();
    assert_eq!(fm.get("claimed_rev"), Some(&s(&head)));
}

fn t0929_setup(h: &Home) -> (String, String) {
    let one = init_code_git(h, &h.root.join("work/proj_1"), "slot 1\n");
    let five = init_code_git(h, &h.root.join("work/proj_5"), "slot 5\n");
    h.write_leases(&t0929_leases(None));
    (one, five)
}

fn t0929_leases(last_change: Option<(&str, &str)>) -> String {
    let row = |n: u32, change: Option<(&str, &str)>| {
        let mut fields = vec![
            ("slot", format!("work/proj_{n}")), ("repo", "proj".into()), ("session", "main".into()),
            ("role", "work".into()), ("state", "leased".into()),
        ];
        if let Some((key, value)) = change {
            fields.iter_mut().find(|(name, _)| *name == key).unwrap().1 = value.into();
        }
        let body: Vec<String> = fields.iter().map(|(key, value)| format!("\"{key}\": \"{value}\"")).collect();
        format!("{{{}}}", body.join(", "))
    };
    format!("{{\"leases\": [{}, {}]}}", row(1, None), row(5, last_change))
}

#[test]
fn t0929_claim_anchor_selected_head_and_task_actor() {
    let h = strict_home();
    let (one, five) = t0929_setup(&h);
    strict_seed_open(&h, "T-9029");
    let run = h.pm(&["claim", "T-9029", "--task", "main", "--repo", "proj", "--slot", "5", "--user", "me"]);
    assert_eq!(run.code, 0, "{run:?}");
    let (fm, _) = load(&h.tickets().join("claimed/T-9029-t.md"));
    assert_eq!(fm.get("claimed_rev"), Some(&s(&five)));
    assert_ne!(five, one);
    assert_eq!(fm.get("claimed_by"), Some(&s("me/main")));
}

#[test]
fn t0929_claim_anchor_failure_before_mutation() {
    // Python 의 `head`·`branch` 는 git 조회 대역이다. 같은 입력 상태를 실제로 만든다: 커밋 없는 저장소(HEAD 없음), 떨어진 HEAD(브랜치 없음).
    for failure in ["ambiguous", "foreign", "idle", "readonly", "missing", "git", "head", "branch"] {
        let h = strict_home();
        t0929_setup(&h);
        let target = h.root.join("work/proj_5");
        let mut argv = vec!["claim", "T-9029", "--task", "main", "--user", "me", "--repo", "proj", "--slot", "5"];
        match failure {
            "ambiguous" => argv.truncate(6),
            "foreign" => h.write_leases(&t0929_leases(Some(("session", "other")))),
            "idle" => h.write_leases(&t0929_leases(Some(("state", "idle")))),
            "readonly" => h.write_leases(&t0929_leases(Some(("role", "readonly")))),
            "missing" => std::fs::remove_dir_all(&target).unwrap(),
            "git" => std::fs::remove_dir_all(target.join(".git")).unwrap(),
            "head" => {
                std::fs::remove_dir_all(&target).unwrap();
                std::fs::create_dir_all(&target).unwrap();
                h.git(&target, &["init", "-q", "-b", "main"]);
            }
            _ => {
                h.git(&target, &["checkout", "-q", "--detach"]);
            }
        }
        let source = strict_seed_open(&h, "T-9029");
        let before = std::fs::read(&source).unwrap();
        let run = h.pm(&argv);
        assert_ne!(run.code, 0, "{failure}: {run:?}");
        assert!(!run.err.is_empty(), "{failure}");
        assert_eq!(std::fs::read(&source).unwrap(), before, "{failure}");
        assert!(!h.tickets().join("claimed/T-9029-t.md").exists(), "{failure}");
        assert!(!h.pm_dir().join("wiki/board.md").exists(), "{failure}: 잠금 안 단계(대시보드)까지 갔다");
    }
}

#[test]
fn t0962_attribution_writes_require_task() {
    // `new` 쪽 몫과 내부 서명 단언(`_cmd_claim_locked` 의 기본값)은 R2-10 과 Python 내부 구조라 옮기지 않았다.
    let h = Home::empty("t0962", Some("alice"));
    let board = strict_board_git(&h);
    let head = init_code_git(&h, &h.root.join("work/proj_1"), "proj\n");
    h.write_leases(r#"{"leases": [{"slot": "work/proj_1", "repo": "proj", "session": "mytask", "state": "leased", "role": "work"}], "tasks": [{"name": "mytask"}]}"#);
    let env = [("PM_SESSION_NAME", "proj_1")];
    let ticket = board.join("tickets/open/T-0001-t.md");
    let before = std::fs::read(&ticket).unwrap();
    let files_before = common_tree(&board.join("tickets"));
    let run = h.pm_env(&["claim", "T-0001"], &env);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.err.contains("--task"), "{}", run.err);
    assert_eq!(std::fs::read(&ticket).unwrap(), before);
    assert_eq!(common_tree(&board.join("tickets")), files_before);
    let run = h.pm_env(&["claim", "T-0001", "--task", "mytask"], &env);
    assert_eq!(run.code, 0, "{run:?}");
    let (fm, _) = load(&board.join("tickets/claimed/T-0001-t.md"));
    assert_eq!(fm.get("claimed_by"), Some(&s("alice/mytask")));
    assert_eq!(fm.get("claimed_rev"), Some(&s(&head)));
}

// ── test_board_concurrency.py ────────────────────────────────────────────

const CONC_TASK: &str = "conc-task";

fn conc_home() -> Home {
    let h = Home::inline("conc", None);
    h.product_slot("binding", 1, CONC_TASK);
    h
}

fn conc_seed(h: &Home, tid: &str, status: &str, depends: &[&str]) {
    let fm = map(vec![("id", s(tid)), ("title", s(&format!("title-{tid}"))), ("status", s(status)), ("depends_on", seq(depends)), ("touches", seq(&[])), ("tags", seq(&[]))]);
    common::dump(&h.tickets().join(status).join(format!("{tid}-seed.md")), &fm, "# seed\n");
}

/// 조회 뒤 읽기 전에 파일이 사라지는 창은 같은 프로세스 안(board 잠금 안의 조회와 읽기 사이)이라 실행 파일 밖에서 열 수 없다. 그 창의
/// 처리(읽기의 NotFound → `claim race lost` 1)는 `pm-cli` 의 단위 시험 `claim_load_window_race_lost_cleanly` 가 실제 읽기 함수로
/// 본다. 여기서는 그 처리가 정상 claim 과 이웃 거절을 바꾸지 않았는지 본다.
#[test]
fn claim_load_window_race_lost_cleanly() {
    let h = conc_home();
    conc_seed(&h, "T-0001", "open", &[]);
    let run = h.pm(&["claim", "T-0001", "--task", CONC_TASK]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(!run.err.contains("claim race lost"));
    let again = h.pm(&["claim", "T-0001", "--task", CONC_TASK]);
    assert_eq!(again.code, 1);
    assert!(again.err.contains("currently in claimed/") && !again.err.contains("claim race lost"), "{}", again.err);
}

#[test]
fn claim_normal_rejections_unaffected() {
    let h = conc_home();
    conc_seed(&h, "T-0009", "claimed", &[]);
    let run = h.pm(&["claim", "T-0009", "--task", CONC_TASK]);
    assert_eq!(run.code, 1);
    assert!(run.err.contains("currently in claimed/") && !run.err.contains("claim race lost"), "{}", run.err);
    conc_seed(&h, "T-0010", "open", &[]);
    conc_seed(&h, "T-0011", "open", &["T-0010"]);
    let run = h.pm(&["claim", "T-0011", "--task", CONC_TASK]);
    assert_eq!(run.code, 1);
    assert!(run.err.contains("is open/, not done") && !run.err.contains("claim race lost"), "{}", run.err);
    conc_seed(&h, "T-0012", "open", &["T-9999"]);
    let run = h.pm(&["claim", "T-0012", "--task", CONC_TASK]);
    assert_eq!(run.code, 1);
    assert!(run.err.contains("dependency T-9999 not found") && !run.err.contains("claim race lost"), "{}", run.err);
    conc_seed(&h, "T-0013", "open", &[]);
    assert_eq!(h.pm(&["claim", "T-0013", "--task", CONC_TASK]).code, 0);
    assert!(h.find("T-0013", "claimed").is_some());
}

/// board 잠금을 이 시험 프로세스가 쥔 채 `pm board claim` 을 띄운다. 쥐고 있는 동안 claim 은 티켓을 옮기지도 대시보드를 쓰지도
/// 못하고(읽기·이동·쓰기·대시보드가 모두 그 잠금 안), 놓으면 끝난다.
#[test]
fn claim_critical_section_holds_board_lock() {
    let h = conc_home();
    conc_seed(&h, "T-0001", "open", &[]);
    let engine_home = h.engine_home();
    let (held_tx, held_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let holder = std::thread::spawn(move || {
        pm_infra::fs::board_lock(&engine_home, || {
            held_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            Ok(())
        })
        .unwrap();
    });
    held_rx.recv().unwrap();
    let mut child = common::hermetic(env!("CARGO_BIN_EXE_pm"), &h.tmp)
        .arg("--home").arg(&h.root).args(["board", "claim", "T-0001", "--task", CONC_TASK])
        .current_dir(&h.root)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(LOCK_PROBE);
    let waiting = child.try_wait().unwrap().is_none();
    let untouched = h.find("T-0001", "open").is_some() && !h.pm_dir().join("wiki/board.md").exists();
    release_tx.send(()).unwrap();
    holder.join().unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(waiting && untouched, "board 잠금을 쥔 동안 claim 이 끝났거나 티켓·대시보드를 건드렸다");
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(h.find("T-0001", "claimed").is_some());
    assert!(h.board_md().contains("T-0001"));
}

/// 대시보드 다시 쓰기의 훑기가 board 잠금 안인지 — 이 시험이 잠금을 쥔 동안 다른 스레드의 `refresh_board` 를 띄우고, 쥔 채로 티켓을
/// 하나 더한 뒤 놓는다. 훑기가 잠금 안이면 더한 티켓까지 보고(OPEN (2)), 잠금 밖이면 더하기 전 상태(OPEN (1))를 쓴다.
#[test]
fn refresh_board_scan_and_write_are_mutually_exclusive() {
    let h = conc_home();
    conc_seed(&h, "T-0001", "open", &[]);
    let engine_home = h.engine_home();
    let (held_tx, held_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let holder_home = engine_home.clone();
    let holder = std::thread::spawn(move || {
        pm_infra::fs::board_lock(&holder_home, || {
            held_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            Ok(())
        })
        .unwrap();
    });
    held_rx.recv().unwrap();
    let refresher_home = engine_home.clone();
    let refresher = std::thread::spawn(move || {
        let sink = || pm_infra::out::Sink { writer: Box::new(std::io::sink()), terminal: false, encoding: pm_infra::out::Encoding::Utf8 };
        let out = pm_infra::out::Out::new(sink(), sink());
        pm_infra::board_dashboard::refresh_board(&refresher_home, &pm_infra::clock::SystemClock, &out).map_err(|error| format!("{error:?}"))
    });
    std::thread::sleep(std::time::Duration::from_millis(300));
    conc_seed(&h, "T-0002", "open", &[]);
    release_tx.send(()).unwrap();
    holder.join().unwrap();
    refresher.join().unwrap().unwrap();
    let text = h.board_md();
    assert!(text.contains("OPEN (2)"), "{text}");
    assert!(text.contains("T-0001") && text.contains("T-0002"));
}

// ── test_identity_args.py (f6_*·t0929_*) ────────────────────────────────

fn workspace(h: &Home, leases: &str, task: &str, repo: Option<&str>, slot: Option<i64>) -> Result<pm_core::identity_args::Workspace, String> {
    let file = h.tmp.0.join("leases.json");
    std::fs::write(&file, format!("{{\"leases\": [{leases}]}}")).unwrap();
    let identity = pm_core::identity_args::parse_identity(repo, slot, Some(task)).unwrap();
    let env = pm_infra::env::Env::from_pairs(Vec::<(String, String)>::new());
    pm_infra::lease_store::resolve_task_workspace(&identity, &file, &env).map_err(|error| match error {
        pm_infra::lease_store::WorkspaceLookupError::Resolution(error) => error.0,
        other => panic!("해소 거절이 아닌 실패: {other:?}"),
    })
}

fn ws_home() -> Home {
    Home::empty("ws", None)
}

#[test]
fn f6_none_unique_holding_auto_resolves() {
    let h = ws_home();
    let ws = workspace(&h, r#"{"slot": "work/A_1", "repo": "A", "session": "job1", "state": "leased"}"#, "job1", None, None).unwrap();
    assert_eq!((ws.slot.as_str(), ws.repo.as_deref(), ws.session.as_deref(), ws.readonly), ("work/A_1", Some("A"), Some("job1"), false));
}

#[test]
fn f6_none_ambiguous_holding_raises() {
    let h = ws_home();
    let error = workspace(&h, r#"{"slot": "work/A_1", "repo": "A", "session": "job2", "state": "leased"}, {"slot": "work/B_1", "repo": "B", "session": "job2", "state": "leased"}"#, "job2", None, None).unwrap_err();
    let repo = error.find("--repo").expect(&error);
    assert!(error[repo..].contains("--slot"), "{error}");
}

#[test]
fn f6_repo_only_unique_in_repo_resolves() {
    let h = ws_home();
    let ws = workspace(&h, r#"{"slot": "work/A_1", "repo": "A", "session": "job3", "state": "leased"}, {"slot": "work/B_1", "repo": "B", "session": "job3", "state": "leased"}"#, "job3", Some("B"), None).unwrap();
    assert_eq!((ws.slot.as_str(), ws.repo.as_deref()), ("work/B_1", Some("B")));
}

#[test]
fn f6_repo_only_multiple_in_repo_raises() {
    let h = ws_home();
    let error = workspace(&h, r#"{"slot": "work/A_1", "repo": "A", "session": "job4", "state": "leased"}, {"slot": "work/A_2", "repo": "A", "session": "job4", "state": "leased"}"#, "job4", Some("A"), None).unwrap_err();
    assert!(error.contains("--slot"), "{error}");
}

#[test]
fn f6_repo_only_none_in_repo_raises() {
    let h = ws_home();
    let error = workspace(&h, r#"{"slot": "work/A_1", "repo": "A", "session": "job5", "state": "leased"}"#, "job5", Some("Z"), None).unwrap_err();
    assert!(error.contains("alloc"), "{error}");
}

#[test]
fn f6_slot_owned_by_task_resolves() {
    let h = ws_home();
    let ws = workspace(&h, r#"{"slot": "work/A_1", "repo": "A", "session": "job6", "state": "leased"}, {"slot": "work/A_2", "repo": "A", "session": "job6", "state": "leased"}"#, "job6", Some("A"), Some(2)).unwrap();
    assert_eq!(ws.slot, "work/A_2");
}

#[test]
fn f6_slot_not_owned_by_task_raises() {
    let h = ws_home();
    let error = workspace(&h, r#"{"slot": "work/A_1", "repo": "A", "session": "job7", "state": "leased"}"#, "job7", Some("A"), Some(9)).unwrap_err();
    assert!(error.contains("보유가 아니"), "{error}");
    assert!(!error.contains("F6") && !error.contains('⑦'), "{error}");
}

#[test]
fn f6_readonly_slot_carve_out_skips_ownership() {
    let h = ws_home();
    let ws = workspace(&h, r#"{"slot": "work/R_1", "repo": "R", "role": "readonly", "state": "leased"}"#, "job9", Some("R"), Some(1)).unwrap();
    assert_eq!(ws.slot, "work/R_1");
    assert!(ws.readonly);
}

#[test]
fn f6_non_readonly_unowned_slot_still_raises() {
    let h = ws_home();
    assert!(workspace(&h, r#"{"slot": "work/R_1", "repo": "R", "session": "other", "state": "leased"}"#, "job9", Some("R"), Some(1)).is_err());
}

#[test]
fn f6_ignores_idle_slots() {
    let h = ws_home();
    let ws = workspace(&h, r#"{"slot": "work/A_1", "repo": "A", "session": "job10", "state": "idle"}, {"slot": "work/A_2", "repo": "A", "session": "job10", "state": "leased"}"#, "job10", None, None).unwrap();
    assert_eq!(ws.slot, "work/A_2");
}

#[test]
fn f6_state_absent_treated_as_leased() {
    let h = ws_home();
    let ws = workspace(&h, r#"{"slot": "work/A_1", "repo": "A", "session": "job11"}"#, "job11", None, None).unwrap();
    assert_eq!(ws.slot, "work/A_1");
}

#[test]
fn f6_cwd_does_not_participate() {
    // 해소 함수는 현재 폴더를 입력으로 받지 않는다. 실행 파일에서도 현재 폴더가 다른 슬롯(B)이어도 `--repo A` 로 해소되는지 claim 으로 본다.
    let h = ws_home();
    let rows = r#"{"slot": "work/A_1", "repo": "A", "session": "job12", "state": "leased"}, {"slot": "work/B_1", "repo": "B", "session": "job12", "state": "leased"}"#;
    assert_eq!(workspace(&h, rows, "job12", Some("A"), None).unwrap().slot, "work/A_1");
    let a = init_code_git(&h, &h.root.join("work/A_1"), "a\n");
    init_code_git(&h, &h.root.join("work/B_1"), "b\n");
    h.write_leases(&format!("{{\"leases\": [{rows}]}}"));
    strict_seed_open(&h, "T-0001");
    let run = common::pm_in(&h.tmp, &h.root, &h.root.join("work/B_1"), &["claim", "T-0001", "--task", "job12", "--repo", "A"], &[]);
    assert_eq!(run.code, 0, "{run:?}");
    let (fm, _) = load(&h.tickets().join("claimed/T-0001-t.md"));
    assert_eq!(fm.get("claimed_rev"), Some(&s(&a)));
}

#[test]
fn t0929_workspace_selects_owned_coordinate() {
    let rows = r#"{"slot": "work/A_1", "repo": "A", "session": "main"}, {"slot": "work/A_5", "repo": "A", "session": "main"}, {"slot": "work/B_1", "repo": "B", "session": "main"}"#;
    for (repo, slot, expected) in [(Some("A"), Some(5), "work/A_5"), (Some("B"), None, "work/B_1")] {
        let h = ws_home();
        let ws = workspace(&h, rows, "main", repo, slot).unwrap();
        assert_eq!((ws.slot.as_str(), ws.session.as_deref(), ws.readonly), (expected, Some("main"), false));
    }
}

#[test]
fn t0929_workspace_rejects_invalid_join() {
    for (key, value) in [("session", "foreign"), ("state", "idle"), ("role", "creating"), ("repo", "B"), ("slot", "work/A_7")] {
        let h = ws_home();
        let mut fields = vec![("slot", "work/A_5"), ("repo", "A"), ("session", "main"), ("state", "leased"), ("role", "work")];
        fields.iter_mut().find(|(name, _)| *name == key).unwrap().1 = value;
        let row: Vec<String> = fields.iter().map(|(k, v)| format!("\"{k}\": \"{v}\"")).collect();
        assert!(workspace(&h, &format!("{{{}}}", row.join(", ")), "main", Some("A"), Some(5)).is_err(), "{key}={value}");
    }
}

#[test]
fn t0929_workspace_ambiguity_preserves_leases() {
    for repo in [None, Some("A")] {
        let h = ws_home();
        let rows = r#"{"slot": "work/A_1", "repo": "A", "session": "main"}, {"slot": "work/A_5", "repo": "A", "session": "main"}"#;
        let file = h.tmp.0.join("leases.json");
        let error = workspace(&h, rows, "main", repo, None).unwrap_err();
        let before = std::fs::read(&file).unwrap();
        assert!(error.contains("--slot") && !error.contains("반납"), "{error}");
        assert_eq!(std::fs::read(&file).unwrap(), before);
        assert_eq!(String::from_utf8(before).unwrap(), format!("{{\"leases\": [{rows}]}}"));
    }
}

#[test]
fn t0929_workspace_readonly_reference_retains_role() {
    for owner in ["", "main"] {
        let h = ws_home();
        let ws = workspace(&h, &format!(r#"{{"slot": "work/A_5", "repo": "A", "session": "{owner}", "role": "readonly"}}"#), "main", Some("A"), Some(5)).unwrap();
        assert!(ws.readonly, "{owner}");
    }
}

#[test]
fn t0929_workspace_conflicting_owners_are_not_first_row() {
    let h = ws_home();
    let rows = r#"{"slot": "work/A_5", "repo": "A", "session": "main"}, {"slot": "work/A_5", "repo": "A", "session": "other"}"#;
    assert!(workspace(&h, rows, "main", Some("A"), Some(5)).is_err());
}

#[test]
fn t0929_workspace_windows_notation_is_same_coordinate() {
    let h = ws_home();
    let ws = workspace(&h, r#"{"slot": "work\\A_5\\", "repo": "A", "session": "main"}"#, "main", Some("A"), Some(5)).unwrap();
    assert_eq!((ws.slot.as_str(), ws.repo.as_deref(), ws.session.as_deref()), ("work/A_5", Some("A"), Some("main")));
}

#[test]
fn t0929_workspace_inactive_readonly_is_not_a_reference() {
    for state in ["idle", "creating"] {
        let h = ws_home();
        let row = format!(r#"{{"slot": "work/A_5", "repo": "A", "session": "", "role": "readonly", "state": "{state}"}}"#);
        assert!(workspace(&h, &row, "main", Some("A"), Some(5)).is_err(), "{state}");
    }
}

/// 시간이 다 된 시험이 남긴 자식 프로세스를 끝낸다(단언 실패로 풀릴 때 포함).
#[cfg(unix)]
struct KillOnDrop(std::process::Child);

#[cfg(unix)]
impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// claim 의 대시보드 다시 쓰기가 board git 잠금과 board 잠금 안인지 — `board.md` 자리에 FIFO 를 두면 claim 은 원격에 올린 뒤
/// 대시보드를 쓰는 자리(FIFO 열기)에서 멈춘다. 멈춘 동안 다른 스레드가 두 잠금을 잡으려 해 1.5초 동안 잡지 못해야 한다. 그 뒤
/// FIFO 를 읽어 claim 을 끝낸다. 시간 상한마다 자식을 끝내고 FIFO 를 풀어 시험이 멈춰 서지 않게 한다.
#[cfg(unix)]
#[test]
fn claim_rewrites_the_dashboard_inside_both_locks() {
    use std::sync::mpsc::{channel, RecvTimeoutError};
    use std::time::{Duration, Instant};
    const LIMIT: Duration = Duration::from_secs(60);
    let h = strict_home();
    strict_board_git(&h);
    let fifo = h.pm_dir().join("wiki/board.md");
    std::fs::create_dir_all(fifo.parent().unwrap()).unwrap();
    let made = std::process::Command::new("mkfifo").arg(&fifo).status().unwrap();
    assert!(made.success(), "mkfifo");
    let remote_before = h.git(&h.remote(), &["rev-parse", "main"]);
    let mut child = KillOnDrop(
        common::hermetic(env!("CARGO_BIN_EXE_pm"), &h.tmp)
            .arg("--home").arg(&h.root).args(["board", "claim", "T-0001", "--task", STRICT_TASK, "--user", "me"])
            .current_dir(&h.root)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap(),
    );
    // 올리기가 끝날 때까지(원격 main 이 바뀜) 기다린다. 그 뒤 claim 은 대시보드 쓰기에서 FIFO 를 열며 멈춘다.
    let started = Instant::now();
    while h.git(&h.remote(), &["rev-parse", "main"]) == remote_before {
        assert!(child.0.try_wait().unwrap().is_none(), "claim 이 올리기 전에 끝났다");
        assert!(started.elapsed() < LIMIT, "claim 이 {LIMIT:?} 안에 원격에 올리지 않았다");
        std::thread::sleep(Duration::from_millis(20));
    }
    let engine_home = h.engine_home();
    let (board_tx, board_rx) = channel();
    let board_home = engine_home.clone();
    let board_probe = std::thread::spawn(move || {
        pm_infra::fs::board_lock(&board_home, || {
            board_tx.send(()).unwrap();
            Ok(())
        })
        .unwrap();
    });
    let (git_tx, git_rx) = channel();
    let git_home = engine_home.clone();
    let git_probe = std::thread::spawn(move || {
        pm_infra::board_git::board_git_lock(&git_home, &path_env(), || {
            git_tx.send(()).unwrap();
            Ok(())
        })
        .unwrap();
    });
    std::thread::sleep(LOCK_PROBE);
    let board_taken = board_rx.try_recv().is_ok();
    let git_taken = git_rx.try_recv().is_ok();
    // FIFO 를 읽어 claim 의 대시보드 쓰기를 풀어 준다.
    let (text_tx, text_rx) = channel();
    let reader_path = fifo.clone();
    std::thread::spawn(move || {
        let _ = text_tx.send(std::fs::read_to_string(&reader_path));
    });
    let board_text = match text_rx.recv_timeout(LIMIT) {
        Ok(read) => read.unwrap(),
        Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => {
            let _ = child.0.kill();
            // 자식이 FIFO 를 열지 않았다면 읽는 쪽이 열기에서 멈춰 있다 — 이쪽에서 쓰기로 열어 풀어 준다.
            std::thread::spawn(move || drop(std::fs::OpenOptions::new().write(true).open(&fifo)));
            panic!("claim 이 {LIMIT:?} 안에 대시보드를 쓰지 않았다");
        }
    };
    let deadline = Instant::now() + LIMIT;
    while child.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "claim 이 대시보드를 쓴 뒤 {LIMIT:?} 안에 끝나지 않았다");
        std::thread::sleep(Duration::from_millis(20));
    }
    let code = child.0.wait().unwrap().code();
    assert!(board_rx.recv_timeout(LIMIT).is_ok() || board_taken, "claim 이 끝난 뒤에도 board 잠금을 잡지 못했다");
    assert!(git_rx.recv_timeout(LIMIT).is_ok() || git_taken, "claim 이 끝난 뒤에도 board git 잠금을 잡지 못했다");
    board_probe.join().unwrap();
    git_probe.join().unwrap();
    assert!(!board_taken, "claim 이 대시보드를 쓰기 전에 board 잠금을 놓았다");
    assert!(!git_taken, "claim 이 대시보드를 쓰기 전에 board git 잠금을 놓았다");
    assert_eq!(code, Some(0));
    assert!(board_text.contains("T-0001"), "{board_text}");
}
