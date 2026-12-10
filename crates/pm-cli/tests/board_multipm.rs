//! multi-PM 정체성 시험 — Python `test_board_multipm.py`(69 가운데 50·1 일부)와 `test_board_per_repo.py`(21 가운데 19)를 옮겼다.
//!
//! 뷰 시험은 실제 실행 파일의 `list` 를 돌린다. 앞 티켓이 옮긴 순수 함수(세션 이름·등록부 읽기·소유 판정)의 시험은 그 함수를 직접
//! 부른다. Rust 에 함수가 없어 옮기지 못한 시험(다음 ID 발행 `_next_id` 14, 등록 prefix `registered_prefixes` 4, 자기 행 채우기
//! `fill_self_repo_row` 1, lint 의 권고 종류 1)은 구현 라운드 파일의 대응표에 까닭과 함께 적었다.

mod common;

use common::{map, opt, s, seq, Home, Run, Tmp};
use pm_core::areas_rules::{parse_areas_text, row_for_prefix, AREAS_COLUMNS, DEFAULT_PROTECTED};
use pm_core::ticket_access::{ticket_owner, AreaRow, ViewInputs};
use pm_core::ticket_rules::{created_by_session, created_by_user, fold_key, fold_lookup, validate_prefix};
use pm_infra::lease_store::session_name;
use pm_pycompat::pyyaml::Value;
use std::collections::BTreeSet;
use std::path::Path;

const WARN_MARK: &str = "세션격리";
const FIX_INIT: &str = "board init --owner";
const FIX_MIGRATE: &str = "migrate-identity";
const FIX_MIGRATE_EXACT: &str = "python3 .project_manager/tools/board.py migrate-identity --task <task> --dry-run";
const FIX_SINGLE_SESSION: &str = "단일-세션 op";
const TWO_USER_AREAS: &str = "# Area Registry\n\n| repo | prefix | git | verify | owner | base | protected | area_owner |\n|---|---|---|---|---|---|---|---|\n| alpha | AL | g:a | command: pytest -q | reg | develop | main | alice |\n| beta | BE | g:b | command: pytest -q | reg | develop | main | bob |\n";

fn board() -> Home {
    Home::inline("multipm", None)
}

fn write_conf(h: &Home, text: &str) {
    std::fs::write(h.pm_dir().join("local.conf"), text).unwrap();
}

fn write_areas(h: &Home, text: &str) {
    std::fs::write(h.pm_dir().join("areas.md"), text).unwrap();
}

/// `_write_records` — `{"leases": [...]}` 행(세션·상태·슬롯).
fn write_records(h: &Home, rows: &[(&str, &str)]) {
    let body: Vec<String> = rows
        .iter()
        .map(|(session, state)| format!("{{\"slot\": \"work/{session}\", \"repo\": \"r\", \"session\": \"{session}\", \"state\": \"{state}\"}}"))
        .collect();
    h.write_leases(&format!("{{\"leases\": [{}]}}", body.join(", ")));
}

fn seed_full(h: &Home, tid: &str, status: &str, created_by: Option<&str>, claimed_by: Option<&str>) {
    let fm = map(vec![
        ("id", s(tid)), ("title", s("seed")), ("status", s(status)), ("created_by", opt(created_by)),
        ("claimed_by", opt(claimed_by)), ("depends_on", seq(&[])), ("tags", seq(&[])),
    ]);
    common::dump(&h.tickets().join(status).join(format!("{tid}-seed.md")), &fm, "# seed\n");
}

fn ids_from(out: &str) -> Vec<String> {
    out.lines()
        .map(str::trim)
        .filter(|line| line.starts_with('[') && line.contains(']'))
        .map(|line| line.split_once(']').unwrap().1.split_whitespace().next().unwrap().to_string())
        .collect()
}

fn list(h: &Home, args: &[&str], env: &[(&str, &str)]) -> Run {
    let mut argv = vec!["list"];
    argv.extend_from_slice(args);
    let run = h.pm_env(&argv, env);
    assert_eq!(run.code, 0, "{run:?}");
    run
}

fn mine_ids(h: &Home, args: &[&str]) -> Vec<String> {
    ids_from(&list(h, args, &[]).out)
}

/// 실행 파일 출력의 첫 줄(대상 저장소 안내)을 뺀 표준 출력.
fn listing(run: &Run) -> &str {
    run.out.split_once('\n').map(|(_, rest)| rest).unwrap_or("")
}

fn env_of(pairs: &[(&str, &str)]) -> pm_infra::env::Env {
    pm_infra::env::Env::from_pairs(pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())))
}

fn session(h: &Home, env: &[(&str, &str)], override_: Option<&str>) -> Option<String> {
    session_name(&h.engine_home(), &env_of(env), override_).unwrap()
}

fn append_area(h: &Home, prefix: &str, repo: &str) {
    let row = pm_infra::areas_store::NewAreaRow { repo, prefix, git: "", owner: "alice", base: "", protected: "", area_owner: "" };
    pm_infra::areas_store::areas_append(&h.engine_home(), &row).unwrap();
}

fn area_rows(h: &Home) -> (Vec<String>, Vec<AreaRow>) {
    match std::fs::read_to_string(h.pm_dir().join("areas.md")) {
        Ok(text) => parse_areas_text(&text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (Vec::new(), Vec::new()),
        Err(error) => panic!("{error}"),
    }
}

fn cell<'a>(row: &'a AreaRow, key: &str) -> Option<&'a str> {
    row.iter().find(|(name, _)| name == key).map(|(_, value)| value.as_str())
}

// ── test_board_multipm.py: 접두·접기 함수 ────────────────────────────────

#[test]
fn validate_prefix_helper() {
    for bad in ["none", "NONE", "None", "pay-x", "pay x", ""] {
        assert!(validate_prefix(bad).is_some(), "{bad:?}");
    }
    for good in ["pay", "Foo", "AAA", "bill_ing", "p2"] {
        assert!(validate_prefix(good).is_none(), "{good:?}");
    }
}

#[test]
fn validate_prefix_rejects_leading_underscore() {
    assert!(validate_prefix("_foo").is_some());
    assert!(validate_prefix("foo_bar").is_none());
    assert!(validate_prefix("f").is_none());
}

#[test]
fn fold_lookup_helper() {
    assert_eq!(fold_lookup("aaa", ["AAA"]), Some("AAA"));
    assert_eq!(fold_lookup("AAA", ["AAA"]), Some("AAA"));
    assert_eq!(fold_lookup("zzz", ["AAA"]), None);
}

#[test]
fn fold_key_helper() {
    assert_eq!(fold_key(Some("AAA")).as_deref(), Some("aaa"));
    assert_eq!(fold_key(Some("aaa")).as_deref(), Some("aaa"));
    assert_eq!(fold_key(None), None);
    assert_ne!(fold_key(Some("AB")), fold_key(Some("ABC")));
}

#[test]
fn real_root_areas_md_untouched() {
    let real = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.project_manager/areas.md");
    assert!(!real.exists());
}

// ── 세션 이름 ────────────────────────────────────────────────────────────

#[test]
fn session_name_prefers_pm_env() {
    let h = board();
    write_conf(&h, "session=from-conf\n");
    write_records(&h, &[("leased-sess", "leased")]);
    assert_eq!(session(&h, &[("PM_SESSION_NAME", "from-pm-env"), ("CLAUDE_SESSION_NAME", "from-alias")], None).as_deref(), Some("from-pm-env"));
}

#[test]
fn session_name_claude_env_is_alias() {
    let h = board();
    write_conf(&h, "session=from-conf\n");
    assert_eq!(session(&h, &[("CLAUDE_SESSION_NAME", "from-alias")], None).as_deref(), Some("from-alias"));
}

#[test]
fn session_name_pm_wins_over_claude() {
    let h = board();
    assert_eq!(session(&h, &[("PM_SESSION_NAME", "new"), ("CLAUDE_SESSION_NAME", "old")], None).as_deref(), Some("new"));
}

#[test]
fn session_name_single_lease_derives_session() {
    let h = board();
    write_records(&h, &[("project_manager_1", "leased")]);
    assert_eq!(session(&h, &[], None).as_deref(), Some("project_manager_1"));
}

#[test]
fn session_name_single_lease_wins_over_local_conf() {
    let h = board();
    write_conf(&h, "session=stale-conf\n");
    write_records(&h, &[("derived-1", "leased")]);
    assert_eq!(session(&h, &[], None).as_deref(), Some("derived-1"));
}

#[test]
fn session_name_two_leases_skips_local_conf_returns_none() {
    let h = board();
    write_conf(&h, "session=some-conf\n");
    write_records(&h, &[("a_1", "leased"), ("b_1", "leased")]);
    assert_eq!(session(&h, &[], None), None);
}

#[test]
fn session_name_idle_leases_not_counted() {
    let h = board();
    write_records(&h, &[("live_1", "leased"), ("old_2", "idle"), ("old_3", "idle")]);
    assert_eq!(session(&h, &[], None).as_deref(), Some("live_1"));
}

#[test]
fn session_name_ignores_local_conf_session() {
    let h = board();
    write_conf(&h, "session=foo\n");
    assert_eq!(session(&h, &[], None), None);
}

#[test]
fn session_name_solo_unbound_returns_none() {
    let h = board();
    assert_eq!(session(&h, &[], None), None);
}

#[test]
fn session_name_override_beats_everything() {
    let h = board();
    write_conf(&h, "session=from-conf\n");
    write_records(&h, &[("leased-1", "leased")]);
    assert_eq!(session(&h, &[("PM_SESSION_NAME", "from-pm-env")], Some("explicit")).as_deref(), Some("explicit"));
}

#[test]
fn session_name_zero_rows_stays_unresolved_even_with_single_registration() {
    let h = board();
    append_area(&h, "SOLO", "solo");
    assert_eq!(session(&h, &[], None), None);
}

#[test]
fn session_name_zero_rows_empty_list_stays_unresolved() {
    let h = board();
    append_area(&h, "SOLO", "solo");
    write_records(&h, &[]);
    assert_eq!(session(&h, &[], None), None);
}

#[test]
fn session_name_single_lease_layer_resolves() {
    let h = board();
    append_area(&h, "SOLO", "solo");
    write_records(&h, &[("other_1", "leased")]);
    assert_eq!(session(&h, &[], None).as_deref(), Some("other_1"));
}

#[test]
fn session_name_two_registrations_stay_unresolved() {
    let h = board();
    append_area(&h, "PAY", "pay");
    append_area(&h, "SHIP", "ship");
    assert_eq!(session(&h, &[], None), None);
}

#[test]
fn session_name_env_beats_record_row() {
    let h = board();
    append_area(&h, "SOLO", "solo");
    h.write_leases(r#"{"leases": [{"slot": ".", "repo": "solo", "session": "solo_1", "state": "leased"}]}"#);
    assert_eq!(session(&h, &[("PM_SESSION_NAME", "from-pm-env")], None).as_deref(), Some("from-pm-env"));
}

#[test]
fn session_name_override_beats_record_row() {
    let h = board();
    append_area(&h, "SOLO", "solo");
    h.write_leases(r#"{"leases": [{"slot": ".", "repo": "solo", "session": "solo_1", "state": "leased"}]}"#);
    assert_eq!(session(&h, &[], Some("explicit")).as_deref(), Some("explicit"));
}

#[test]
fn session_name_corrupt_json_records_stays_unresolved() {
    let h = board();
    append_area(&h, "SOLO", "solo");
    h.write_leases("{not valid json");
    // Python 은 손상 기록을 빈 목록으로 접어 None 이다. Rust 판(R3-02 `leased_sessions`)은 손상을 엔진 오류로 끝낸다(공통 규칙:
    // 실패를 빈 값으로 바꾸지 않음). 두 판 모두 이름을 지어내지 않는다 — Rust 는 값 대신 오류이고 명령도 엔진 오류 1 이다.
    let result = session_name(&h.engine_home(), &env_of(&[]), None);
    assert!(result.is_err(), "{result:?}");
    let run = h.pm(&["list", "--mine"]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.err.contains("[엔진 오류]"), "{}", run.err);
}

// ── claim·list ───────────────────────────────────────────────────────────

#[test]
fn cmd_claim_fail_loud_when_session_ambiguous() {
    let h = board();
    write_conf(&h, "session=some-conf\n");
    write_records(&h, &[("a_1", "leased"), ("b_1", "leased")]);
    seed_full(&h, "T-0001", "open", None, None);
    let before = std::fs::read(h.at("T-0001", "open")).unwrap();
    let run = h.pm(&["claim", "T-0001"]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.err.contains("--task"), "{}", run.err);
    assert_eq!(std::fs::read(h.at("T-0001", "open")).unwrap(), before);
}

#[test]
fn cmd_list_mine_unbound_surfaces_unbind_note() {
    let h = board();
    seed_full(&h, "T-0001", "open", None, None);
    let run = list(&h, &["--mine"], &[]);
    assert!(run.err.contains("비바인딩"), "{}", run.err);
    assert!(!run.out.contains("비바인딩"));
}

#[test]
fn mine_excludes_other_users_unclaimed_open() {
    let h = board();
    write_areas(&h, TWO_USER_AREAS);
    write_conf(&h, "identity.user=alice\nsession=alpha_1\n");
    seed_full(&h, "T-AL-001", "open", Some("alice/alpha_1"), None);
    seed_full(&h, "T-BE-001", "open", Some("bob/beta_1"), None);
    assert_eq!(mine_ids(&h, &["--mine"]), ["T-AL-001"]);
}

#[test]
fn mine_includes_my_claim_and_my_area_open() {
    let h = board();
    write_areas(&h, TWO_USER_AREAS);
    write_conf(&h, "identity.user=alice\nsession=alpha_1\n");
    seed_full(&h, "T-AL-001", "open", Some("alice/alpha_1"), None);
    seed_full(&h, "T-BE-005", "claimed", None, Some("alice/alpha_1"));
    seed_full(&h, "T-BE-001", "open", Some("bob/beta_1"), None);
    let ids: BTreeSet<String> = mine_ids(&h, &["--mine"]).into_iter().collect();
    assert_eq!(ids, ["T-AL-001", "T-BE-005"].iter().map(|id| id.to_string()).collect());
}

#[test]
fn mine_created_by_fallback_excludes_other_no_area_owner() {
    let h = board();
    write_conf(&h, "identity.user=alice\nsession=alpha_1\n");
    seed_full(&h, "T-0001", "open", Some("alice/alpha_1"), None);
    seed_full(&h, "T-0002", "open", Some("bob/beta_1"), None);
    assert_eq!(mine_ids(&h, &["--mine"]), ["T-0001"]);
}

#[test]
fn created_by_fallback_bare_user() {
    let h = board();
    write_conf(&h, "identity.user=alice\nsession=alpha_1\n");
    seed_full(&h, "T-0001", "open", Some("alice"), None);
    seed_full(&h, "T-0002", "open", Some("bob"), None);
    assert_eq!(mine_ids(&h, &["--mine"]), ["T-0001"]);
}

#[test]
fn solo_all_open_degrade_preserved() {
    let h = board();
    write_conf(&h, "identity.user=alice\nsession=alpha_1\n");
    seed_full(&h, "T-0001", "open", Some("alice/alpha_1"), None);
    seed_full(&h, "T-0002", "open", None, None);
    let ids: BTreeSet<String> = mine_ids(&h, &["--mine"]).into_iter().collect();
    assert_eq!(ids.len(), 2, "{ids:?}");
}

#[test]
fn solo_no_identity_all_open_preserved() {
    let h = board();
    seed_full(&h, "T-0001", "open", None, None);
    seed_full(&h, "T-0002", "open", None, None);
    seed_full(&h, "T-0003", "claimed", None, Some("alpha_1"));
    let ids: BTreeSet<String> = mine_ids(&h, &["--all"]).into_iter().collect();
    assert_eq!(ids, ["T-0001", "T-0002", "T-0003"].iter().map(|id| id.to_string()).collect());
}

#[test]
fn multi_user_unresolved_owner_strict_excludes() {
    let h = board();
    write_conf(&h, "identity.user=alice\nsession=alpha_1\n");
    seed_full(&h, "T-0001", "open", Some("alice/alpha_1"), None);
    seed_full(&h, "T-0002", "claimed", None, Some("bob/beta_1"));
    seed_full(&h, "T-0003", "open", None, None);
    assert_eq!(mine_ids(&h, &["--mine"]), ["T-0001"]);
}

fn distinct(h: &Home) -> usize {
    pm_infra::ticket_access::distinct_ticket_users(&h.engine_home(), &common::null_out()).unwrap()
}

#[test]
fn distinct_ticket_users_counts_created_and_claimed() {
    let h = board();
    seed_full(&h, "T-0001", "open", Some("alice/alpha_1"), None);
    seed_full(&h, "T-0002", "claimed", None, Some("bob/beta_1"));
    seed_full(&h, "T-0003", "open", Some("alpha_2"), None);
    assert_eq!(distinct(&h), 3);
}

#[test]
fn distinct_ticket_users_slot_only_claim_excluded() {
    let h = board();
    seed_full(&h, "T-0001", "open", Some("alice/alpha_1"), None);
    seed_full(&h, "T-0002", "claimed", None, Some("alpha_1"));
    assert_eq!(distinct(&h), 1);
}

#[test]
fn distinct_ticket_users_empty_board_zero() {
    assert_eq!(distinct(&board()), 0);
}

#[test]
fn created_by_user_extraction() {
    assert_eq!(created_by_user(Some(&s("alice/alpha_1"))).as_deref(), Some("alice"));
    assert_eq!(created_by_user(Some(&s("alice"))).as_deref(), Some("alice"));
    assert_eq!(created_by_user(Some(&s("a/b/slot"))).as_deref(), Some("a/b"));
    assert_eq!(created_by_user(Some(&s(""))), None);
    assert_eq!(created_by_user(None), None);
    assert_eq!(created_by_user(Some(&Value::Null)), None);
}

fn owner_of(h: &Home, fm: &Value, in_use: bool) -> Option<String> {
    let (_, rows) = area_rows(h);
    let inputs = ViewInputs { areas: &rows, my_user: None, my_slot: None, area_owner_in_use: in_use, multi_user: false };
    ticket_owner(&inputs, fm)
}

#[test]
fn ticket_owner_area_owner_first() {
    let h = board();
    write_areas(&h, TWO_USER_AREAS);
    assert_eq!(owner_of(&h, &map(vec![("id", s("T-AL-001")), ("created_by", s("bob/beta_1"))]), true).as_deref(), Some("alice"));
}

#[test]
fn ticket_owner_created_by_fallback() {
    let h = board();
    assert_eq!(owner_of(&h, &map(vec![("id", s("T-0001")), ("created_by", s("carol/x_1"))]), false).as_deref(), Some("carol"));
}

#[test]
fn ticket_owner_none_when_unresolved() {
    let h = board();
    assert_eq!(owner_of(&h, &map(vec![("id", s("T-0001"))]), false), None);
}

const BOB_TICKETS: [&str; 2] = ["T-BE-001", "T-BE-002"];

fn seed_userfirst_board(h: &Home, areas: bool) {
    if areas {
        write_areas(h, TWO_USER_AREAS);
    }
    write_conf(h, "identity.user=alice\nsession=alpha_1\n");
    seed_full(h, "T-AL-001", "open", Some("alice/alpha_1"), None);
    seed_full(h, "T-AL-002", "claimed", None, Some("alice/alpha_1"));
    seed_full(h, "T-AL-003", "claimed", None, Some("alice/alpha_2"));
    seed_full(h, "T-BE-001", "open", Some("bob/beta_1"), None);
    seed_full(h, "T-BE-002", "claimed", None, Some("bob/beta_1"));
}

#[test]
fn userfirst_no_other_user_leak_in_any_filter_view() {
    // `--repo`·`--slot` 렌즈는 T-0962 로 `list` 가 받지 않는다(인자 오류 2). Python 시험은 그 인자를 해석을 거치지 않고 넣는다.
    for areas in [true, false] {
        let h = board();
        seed_userfirst_board(&h, areas);
        let ids = mine_ids(&h, &["--mine"]);
        assert!(!ids.iter().any(|id| BOB_TICKETS.contains(&id.as_str())), "{areas}: {ids:?}");
        for lens in [&["--repo", "alpha", "--slot", "1"][..], &["--repo", "alpha"][..]] {
            let mut argv = vec!["list"];
            argv.extend_from_slice(lens);
            let run = h.pm(&argv);
            assert_eq!(run.code, 2, "{lens:?}");
            assert!(!BOB_TICKETS.iter().any(|id| run.out.contains(id)));
        }
    }
}

#[test]
fn userfirst_mine_is_all_my_slots() {
    let h = board();
    seed_userfirst_board(&h, true);
    let ids: BTreeSet<String> = mine_ids(&h, &["--mine"]).into_iter().collect();
    assert_eq!(ids, ["T-AL-001", "T-AL-002", "T-AL-003"].iter().map(|id| id.to_string()).collect());
}

// ── loud-warn ────────────────────────────────────────────────────────────

#[test]
fn cmd_list_loud_warn_on_strict_exclude() {
    let h = board();
    write_conf(&h, "identity.user=alice\n");
    seed_full(&h, "T-0001", "open", Some("alice/alpha_1"), None);
    seed_full(&h, "T-0002", "claimed", None, Some("bob/beta_1"));
    seed_full(&h, "T-0003", "open", None, None);
    let run = list(&h, &["--mine"], &[("PM_SESSION_NAME", "alpha_1")]);
    assert!(run.err.contains(WARN_MARK) && run.err.contains(FIX_INIT) && run.err.contains(FIX_MIGRATE), "{}", run.err);
    assert_eq!(run.err.matches('\n').count(), 1, "{}", run.err);
    assert!(!run.out.contains(WARN_MARK));
    assert_eq!(ids_from(&run.out), ["T-0001"]);
}

#[test]
fn cmd_list_loud_warn_on_identity_unresolved() {
    let h = board();
    seed_full(&h, "T-0001", "open", Some("alice/alpha_1"), None);
    seed_full(&h, "T-0002", "open", Some("bob/beta_1"), None);
    let run = list(&h, &["--mine"], &[]);
    assert!(run.err.contains(WARN_MARK) && run.err.contains(FIX_INIT), "{}", run.err);
    assert!(!run.out.contains(WARN_MARK));
    assert_eq!(listing(&run).trim(), "(no tickets)");
}

#[test]
fn cmd_list_solo_no_warn() {
    let h = board();
    write_conf(&h, "identity.user=alice\nsession=alpha_1\n");
    seed_full(&h, "T-0001", "open", Some("alice/alpha_1"), None);
    seed_full(&h, "T-0002", "open", None, None);
    let run = list(&h, &["--mine"], &[]);
    assert!(!run.err.contains(WARN_MARK));
    let ids: BTreeSet<String> = ids_from(&run.out).into_iter().collect();
    assert_eq!(ids.len(), 2);
}

#[test]
fn cmd_list_clean_strict_no_warn() {
    let h = board();
    write_areas(&h, TWO_USER_AREAS);
    write_conf(&h, "identity.user=alice\nsession=alpha_1\n");
    seed_full(&h, "T-AL-001", "open", Some("alice/alpha_1"), None);
    seed_full(&h, "T-BE-001", "open", Some("bob/beta_1"), None);
    let run = list(&h, &["--mine"], &[]);
    assert!(!run.err.contains(WARN_MARK));
    assert_eq!(ids_from(&run.out), ["T-AL-001"]);
}

#[test]
fn cmd_list_all_no_warn() {
    let h = board();
    write_conf(&h, "identity.user=alice\nsession=alpha_1\n");
    seed_full(&h, "T-0001", "open", Some("alice/alpha_1"), None);
    seed_full(&h, "T-0002", "open", Some("bob/beta_1"), None);
    let run = list(&h, &["--all"], &[]);
    assert!(!run.err.contains(WARN_MARK));
    assert_eq!(ids_from(&run.out).len(), 2);
}

#[test]
fn default_view_warns_when_legacy_created_by_mimics_a_user() {
    let h = board();
    write_conf(&h, "identity.user=alice\nsession=alpha_1\n");
    seed_full(&h, "T-0001", "open", Some("alpha_1"), None);
    seed_full(&h, "T-0002", "done", Some("alice/other_1"), None);
    let run = list(&h, &[], &[]);
    assert_eq!(listing(&run).trim(), "(no tickets)");
    assert!(run.err.contains(WARN_MARK) && run.err.contains(FIX_MIGRATE_EXACT), "{}", run.err);
    assert_eq!(ids_from(&list(&h, &["--all"], &[]).out), ["T-0001"]);
}

#[test]
fn default_view_warns_when_solo_git_email_changed() {
    let h = board();
    write_conf(&h, "identity.user=new@example.com\nsession=alpha_1\n");
    seed_full(&h, "T-0001", "open", Some("old@example.com/alpha_1"), None);
    seed_full(&h, "T-0002", "done", Some("new@example.com/alpha_1"), None);
    let run = list(&h, &[], &[]);
    assert_eq!(listing(&run).trim(), "(no tickets)");
    assert!(run.err.contains(WARN_MARK) && run.err.contains("email"), "{}", run.err);
    assert_eq!(ids_from(&list(&h, &["--all"], &[]).out), ["T-0001"]);
}

#[test]
fn cmd_list_email_change_solo_misjudged_multi_user() {
    let h = board();
    write_conf(&h, "identity.user=new@example.com\n");
    seed_full(&h, "T-0001", "open", Some("old@example.com/alpha_1"), None);
    seed_full(&h, "T-0002", "open", None, None);
    seed_full(&h, "T-0003", "claimed", None, Some("new@example.com/alpha_1"));
    let run = list(&h, &["--mine"], &[("PM_SESSION_NAME", "alpha_1")]);
    assert_eq!(ids_from(&run.out), ["T-0003"]);
    assert!(!run.out.contains("T-0001") && !run.out.contains("T-0002"));
    for part in [WARN_MARK, FIX_MIGRATE_EXACT, FIX_SINGLE_SESSION, "email"] {
        assert!(run.err.contains(part), "{part}: {}", run.err);
    }
    assert_eq!(run.err.matches('\n').count(), 1);
    assert!(!run.out.contains(WARN_MARK));
}

#[test]
fn cmd_list_loud_warn_carries_exact_migrate_fix() {
    let h = board();
    write_conf(&h, "identity.user=alice\nsession=alpha_1\n");
    seed_full(&h, "T-0001", "open", Some("alice/alpha_1"), None);
    seed_full(&h, "T-0002", "claimed", None, Some("bob/beta_1"));
    seed_full(&h, "T-0003", "open", None, None);
    let run = list(&h, &["--mine"], &[]);
    for part in [WARN_MARK, FIX_MIGRATE_EXACT, FIX_SINGLE_SESSION, FIX_INIT] {
        assert!(run.err.contains(part), "{part}: {}", run.err);
    }
}

#[test]
fn cmd_list_genuine_multiuser_strict_exclude_unchanged() {
    let h = board();
    write_conf(&h, "identity.user=alice\nsession=alpha_1\n");
    seed_full(&h, "T-0001", "open", Some("alice/alpha_1"), None);
    seed_full(&h, "T-0002", "open", Some("bob/beta_1"), None);
    seed_full(&h, "T-0003", "open", None, None);
    let run = list(&h, &["--mine"], &[]);
    assert_eq!(ids_from(&run.out), ["T-0001"]);
    assert!(run.err.contains(WARN_MARK));
}

#[test]
fn t0962_session_token_is_not_parsed_as_slot() {
    // 몫: 세션 `alpha_1` 이 생성 세션 판정에서 슬롯으로 읽히지 않는다. 등록 prefix·prefix 유도(`registered_prefixes`·`id_prefix`)는
    // R2-10 의 함수라 Rust 에 없다(대응표에 적음). 같은 홈의 기본 뷰가 세션 `alpha_1` 을 슬롯 좌표로 풀지 않는지 실행 파일로도 본다.
    assert_eq!(created_by_session("alpha_1"), None);
    let h = board();
    write_areas(&h, "# Area Registry\n\n| repo | prefix | git | verify | owner |\n|---|---|---|---|---|\n| alpha | al | g:a | command: go test | reg |\n| beta | be | g:b |  | reg |\n");
    seed_full(&h, "T-al-001", "open", Some("alpha_1"), None);
    let run = list(&h, &[], &[("PM_SESSION_NAME", "alpha_1")]);
    assert!(!run.err.contains("[중단]"), "{}", run.err);
}

// ── test_board_per_repo.py ───────────────────────────────────────────────

const NEW_SCHEMA: &str = "# Area Registry\n\n| repo | prefix | git | verify | owner |\n|---|---|---|---|---|\n| service-a | PAY | git@github.com:me/a.git | command: pytest -q | alice |\n| service-b | ACC | git@github.com:me/b.git | command: go test ./... | bob |\n";
const BASE_SCHEMA: &str = "# Area Registry\n\n| repo | prefix | git | verify | owner | base |\n|---|---|---|---|---|---|\n| service-a | PAY | git@github.com:me/a.git | command: pytest -q | alice | develop |\n| service-b | ACC | git@github.com:me/b.git | command: go test ./... | bob |  |\n";
const PROTECTED_SCHEMA: &str = "# Area Registry\n\n| repo | prefix | git | verify | owner | base | protected |\n|---|---|---|---|---|---|---|\n| service-a | PAY | git@github.com:me/a.git | command: pytest -q | alice | develop | main,develop |\n| service-b | ACC | git@github.com:me/b.git | command: go test ./... | bob |  |  |\n";
const OLD_SCHEMA: &str = "# Area Registry\n\n| prefix | area | owner |\n|---|---|---|\n| PAY | 결제 | alice |\n| ACC | 정산 | bob |\n";
const AREA_OWNER_SCHEMA: &str = "# Area Registry\n\n| repo | prefix | git | verify | owner | base | protected | area_owner |\n|---|---|---|---|---|---|---|---|\n| service-a | PAY | git@github.com:me/a.git | command: pytest -q | alice | develop | main | alice |\n| service-b | ACC | git@github.com:me/b.git | command: go test ./... | bob |  |  |  |\n";

fn rows_of(text: &str) -> (Vec<String>, Vec<AreaRow>) {
    let h = board();
    write_areas(&h, text);
    area_rows(&h)
}

/// 이 파일의 `_area_owner(repo)` — 그 repo 행의 비지 않은 area_owner.
fn area_owner(h: &Home, repo: &str) -> Option<String> {
    let (_, rows) = area_rows(h);
    rows.iter().find(|row| cell(row, "repo") == Some(repo)).and_then(|row| cell(row, "area_owner")).filter(|v| !v.is_empty()).map(str::to_string)
}

#[test]
fn parse_areas_new_schema_maps_columns() {
    let (header, rows) = rows_of(NEW_SCHEMA);
    assert_eq!(header, ["repo", "prefix", "git", "verify", "owner"]);
    assert_eq!(rows.len(), 2);
    let expected: AreaRow = [("repo", "service-a"), ("prefix", "PAY"), ("git", "git@github.com:me/a.git"), ("verify", "command: pytest -q"), ("owner", "alice")]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    assert_eq!(rows[0], expected);
    assert_eq!(cell(&rows[1], "verify"), Some("command: go test ./..."));
}

#[test]
fn parse_areas_absent_registry_is_empty() {
    let (header, rows) = area_rows(&board());
    assert!(header.is_empty() && rows.is_empty());
}

#[test]
fn areas_row_for_prefix_resolves_active_repo() {
    let (_, rows) = rows_of(NEW_SCHEMA);
    assert_eq!(row_for_prefix(&rows, "ACC").and_then(|row| cell(row, "repo")), Some("service-b"));
    assert!(row_for_prefix(&rows, "NOPE").is_none());
}

#[test]
fn parse_areas_old_schema_missing_columns_empty() {
    let (_, rows) = rows_of(OLD_SCHEMA);
    assert_eq!(cell(&rows[0], "prefix"), Some("PAY"));
    assert_eq!(cell(&rows[0], "verify"), None);
}

#[test]
fn parse_areas_base_schema_maps_base_column() {
    let (header, rows) = rows_of(BASE_SCHEMA);
    assert_eq!(header, ["repo", "prefix", "git", "verify", "owner", "base"]);
    assert_eq!(cell(&rows[0], "base"), Some("develop"));
    assert_eq!(cell(&rows[1], "base"), Some(""));
}

#[test]
fn parse_areas_old_schema_has_no_base_key() {
    let (_, rows) = rows_of(NEW_SCHEMA);
    assert_eq!(cell(&rows[0], "base"), None);
}

#[test]
fn parse_areas_protected_schema_maps_protected_column() {
    let (header, rows) = rows_of(PROTECTED_SCHEMA);
    assert_eq!(header, ["repo", "prefix", "git", "verify", "owner", "base", "protected"]);
    assert_eq!(cell(&rows[0], "protected"), Some("main,develop"));
    assert_eq!(cell(&rows[1], "protected"), Some(""));
}

#[test]
fn default_protected_constant() {
    assert_eq!(DEFAULT_PROTECTED, ["main", "master", "develop"]);
}

#[test]
fn parse_areas_area_owner_schema_maps_column() {
    let (header, rows) = rows_of(AREA_OWNER_SCHEMA);
    assert_eq!(header, ["repo", "prefix", "git", "verify", "owner", "base", "protected", "area_owner"]);
    assert_eq!(cell(&rows[0], "area_owner"), Some("alice"));
    assert_eq!(cell(&rows[1], "area_owner"), Some(""));
}

#[test]
fn areas_columns_canonical_includes_area_owner() {
    assert_eq!(AREAS_COLUMNS, ["repo", "prefix", "git", "verify", "owner", "base", "protected", "area_owner"]);
}

#[test]
fn repo_area_owner_resolves_from_areas() {
    let h = board();
    write_areas(&h, AREA_OWNER_SCHEMA);
    assert_eq!(area_owner(&h, "service-a").as_deref(), Some("alice"));
}

#[test]
fn repo_area_owner_empty_column_is_none() {
    let h = board();
    write_areas(&h, AREA_OWNER_SCHEMA);
    assert_eq!(area_owner(&h, "service-b"), None);
}

#[test]
fn repo_area_owner_old_schema_is_none() {
    let h = board();
    for text in [PROTECTED_SCHEMA, BASE_SCHEMA, NEW_SCHEMA] {
        write_areas(&h, text);
        assert_eq!(area_owner(&h, "service-a"), None);
    }
}

#[test]
fn repo_area_owner_does_not_overload_owner() {
    let (_, rows) = rows_of(AREA_OWNER_SCHEMA);
    let pay = row_for_prefix(&rows, "PAY").unwrap();
    assert_eq!((cell(pay, "owner"), cell(pay, "area_owner")), (Some("alice"), Some("alice")));
    let acc = row_for_prefix(&rows, "ACC").unwrap();
    assert_eq!((cell(acc, "owner"), cell(acc, "area_owner")), (Some("bob"), Some("")));
}

#[test]
fn repo_area_owner_absent_repo_is_none() {
    let h = board();
    write_areas(&h, AREA_OWNER_SCHEMA);
    assert_eq!(area_owner(&h, "nope"), None);
}

#[test]
fn repo_area_owner_no_registry_is_none() {
    assert_eq!(area_owner(&board(), "service-a"), None);
}

#[test]
fn session_name_ignores_local_conf() {
    let h = board();
    write_conf(&h, "session=foo\n");
    assert_eq!(session(&h, &[], None), None);
}

#[test]
fn session_name_env_is_the_explicit_layer() {
    let h = board();
    write_conf(&h, "session=foo\n");
    assert_eq!(session(&h, &[("CLAUDE_SESSION_NAME", "from-env")], None).as_deref(), Some("from-env"));
}

#[test]
fn per_repo_real_root_areas_md_untouched() {
    // test_board_per_repo.py::test_real_root_areas_md_untouched (같은 이름의 multipm 시험과 한 파일이라 이름을 달리했다).
    let _ = Tmp::new("perrepo");
    assert!(!Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.project_manager/areas.md").exists());
}
