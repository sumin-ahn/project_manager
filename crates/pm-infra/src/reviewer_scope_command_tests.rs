//! 추가 리뷰 대상 저장소·소유 PM 홈·설정 출처·raw 자리 흐름 시험(설계 8장, 13.3절) — 격리한 실제 git 으로 PM 홈 둘과 그 슬롯을 만든다.
//! `test_target_repo_resolution.py`·`test_additional_reviewer_pm_home_check.py`·`test_raw_output_records.py`·`test_conf_resolution_provenance.py`
//! 의 추가 리뷰어 몫.

use crate::paths::display;
use crate::reviewer_command::AdditionalReviewArgs;
use crate::reviewer_command_tests::{answers, base_args, some, Raise, ReviewFlow, PASS};
use pm_core::exit::Exit;
use pm_pycompat::pyjson::JValue;

const TOUCHES: &str = "touches:\n  - work/code_1/x.py\n";

fn provenance(err: &str) -> String {
    err.lines().next().unwrap_or_default().to_string()
}

/// Python `test_main_pm_home_ticket_derives_board_and_diff_separately`·`test_slot_own_ticket_does_not_change_the_owning_pm_home`·
/// `test_registered_worktree_real_round_still_uses_pm_home_record` — 티켓 touches 가 슬롯을 고르고 기록·raw 는 PM 홈에 남는다.
#[test]
fn ticket_touches_select_the_slot_and_the_pm_home_keeps_the_record() {
    let home = ReviewFlow::new("rs-ticket");
    home.ticket("T-0001", "open", TOUCHES, "본문\n");
    let ran = home.run(&AdditionalReviewArgs { ticket: some("T-0001"), ..base_args() }, vec![answers(&crate::reviewer_command_tests::review_block(&[]))]);
    assert_eq!(ran.exit(), Exit::Success, "{}", ran.err);
    let first = provenance(&ran.err);
    assert!(first.contains(&format!(" · diff_root={} · pm_home={} · ", display(&home.flow.tree), display(home.home()))), "{first}");
    assert_eq!(home.count("T-0001"), 1);
    assert_eq!(home.raw_rows(None).len(), 1, "raw 는 소유 PM 홈");
    assert!(ran.err.contains("검토 경로: ['x.py']"));
}

/// Python `test_empty_inline_touches_fails_before_diff`·`test_ticket_resolution_failure_never_calls_diff`.
#[test]
fn ticket_scope_failures_stop_before_diff() {
    let home = ReviewFlow::new("rs-empty");
    home.ticket("T-0001", "open", "touches: []\n", "본문\n");
    let ran = home.run(&AdditionalReviewArgs { ticket: some("T-0001"), ..base_args() }, vec![]);
    assert_eq!(ran.exit(), Exit::Rejected);
    assert_eq!(
        ran.err,
        format!(
            "오류: 추가 리뷰 대상 저장소 해소 실패 — board 대상 저장소 {}: ticket T-0001 의 touches 가 비어 있어 검토 범위를 확정할 수 없습니다.\n",
            display(home.home())
        )
    );
    let missing = home.run(&AdditionalReviewArgs { ticket: some("T-0999"), ..base_args() }, vec![]);
    assert!(missing.err.starts_with("오류: 추가 리뷰 대상 저장소 해소 실패 — ticket T-0999 을 해소된 board에서 찾지 못했습니다: "), "{}", missing.err);
    assert!(!missing.err.contains("검토 경로") && missing.launches == 0);
}

/// Python `test_configured_review_paths_selects_same_changed_slot_used_for_diff`·`test_main_pm_home_no_paths_derives_worktree`·
/// `test_worktree_change_selects_its_slot_over_commit_only_slot` — 인자 없는 실행은 설정 경로로 바뀐 슬롯을 고른다.
#[test]
fn configured_paths_select_the_changed_slot() {
    let home = ReviewFlow::new("rs-conf");
    let ran = home.run(&AdditionalReviewArgs { no_review_ticket: true, ..base_args() }, vec![answers(PASS)]);
    assert_eq!(ran.exit(), Exit::Success, "{}", ran.err);
    assert!(provenance(&ran.err).contains(&format!(" · diff_root={} · ", display(&home.flow.tree))));
}

/// Python `test_main_pm_home_with_paths_passes_check`·`test_external_ticket_uses_board_home_and_worktree_diff_from_both_shell_dirs` — 슬롯의 절대
/// `--paths` 는 그 슬롯이 diff 뿌리다.
#[test]
fn absolute_paths_pick_their_repository() {
    let home = ReviewFlow::new("rs-abs");
    let path = display(&home.flow.tree.join("x.py"));
    let ran = home.run(&AdditionalReviewArgs { paths: Some(vec![path]), dry_run: true, ..base_args() }, vec![]);
    assert_eq!(ran.exit(), Exit::Success, "{}", ran.err);
    assert!(ran.err.contains("검토 경로: ['x.py']"), "{}", ran.err);
}

/// Python `test_main_worktree_shape_no_block`·`test_main_local_upstream_adopter_ticket_not_blocked` — 엔진 저장소가 대여 슬롯이면(`--home <슬롯>`)
/// 슬롯 자신이 diff 뿌리이고 소유 PM 홈은 그 PM 홈이다.
#[test]
fn engine_slot_is_its_own_diff_root() {
    let home = ReviewFlow::new("rs-slot");
    let ran = home.run_with(&AdditionalReviewArgs { paths: Some(vec!["x.py".into()]), dry_run: true, ..base_args() }, vec![], Raise::Never, &home.flow.tree.clone());
    assert_eq!(ran.exit(), Exit::Success, "{}", ran.err);
    assert!(provenance(&ran.err).contains(&format!(" · diff_root={} · pm_home={} · ", display(&home.flow.tree), display(home.home()))), "{}", ran.err);
}

/// 다른 PM 홈의 슬롯 — 명시 절대 `--paths` 는 그 소유 PM 홈의 설정·기록·raw 를 쓴다(Python `test_explicit_paths_escape_cross_owned_conf_block`·
/// `test_explicit_paths_escape_default_paths_cross_owned_block`·`test_external_raw_storage_anchor_is_resolved_pm_home_owner`·
/// `test_round_record_counts_continue_across_diff_roots`). 티켓 선택과 인자 없는 실행은 소유 PM 홈이 다르면 호출 전에 거절한다(Python
/// `test_config_paths_from_other_pm_home_block_before_external_send`·`test_default_review_paths_cross_owned_slot_blocks_before_external_send`).
#[test]
fn another_pm_home_slot() {
    let engine = ReviewFlow::new("rs-own-a");
    let other = ReviewFlow::new("rs-own-b");
    let target = display(&other.flow.tree.join("x.py"));
    let ran = engine.run(&AdditionalReviewArgs { paths: Some(vec![target.clone()]), review_ticket: some("R-x"), ..base_args() }, vec![answers(PASS)]);
    assert_eq!(ran.exit(), Exit::Success, "{}", ran.err);
    assert!(provenance(&ran.err).contains(&format!("pm_home={}", display(other.home()))), "{}", ran.err);
    assert_eq!((other.count("R-x"), engine.record_path().exists(), other.raw_rows(None).len()), (1, false, 1));
    engine.ticket("T-0001", "open", &format!("touches:\n  - {target}\n"), "본문\n");
    let ticketed = engine.run(&AdditionalReviewArgs { ticket: some("T-0001"), ..base_args() }, vec![]);
    assert_eq!(ticketed.exit(), Exit::Rejected);
    assert!(ticketed.err.contains("ticket board 소유 PM 홈과 diff worktree의 lease 소유 PM 홈이 다릅니다: board="), "{}", ticketed.err);
    engine.add_conf(&format!("additional_reviewer.paths={target}"));
    let derived = engine.run(&AdditionalReviewArgs { no_review_ticket: true, ..base_args() }, vec![]);
    assert_eq!(derived.exit(), Exit::Rejected);
    assert!(derived.err.contains("인자 없는 실행의 검토 범위(local.conf additional_reviewer.paths 또는 엔진 고정 기본 경로)를 최초 PM 홈에서 파생해"), "{}", derived.err);
    assert_eq!(derived.launches + ticketed.launches, 0);
}

/// Python `test_unregistered_snapshot_run_fails_before_record_raw_or_spawn`·`test_unresolvable_pm_home_fails_loud_and_writes_no_raw`·
/// `test_unregistered_worktree_fails_loud_for_delegate_and_review`(추가 리뷰어 몫) — 엔진 저장소가 PM 홈 아닌 저장소의 미등록 linked worktree 면
/// 소유 PM 홈을 정하지 못해 예약·raw·호출 앞에서 종료 1 이다(자기 저장소로 낮추지 않는다).
#[test]
fn unregistered_worktree_is_refused_before_any_record() {
    let home = ReviewFlow::new("rs-unreg");
    let snapshot = unregistered_snapshot(&home);
    let output_dir = home.flow.tmp.join("raw");
    let args = AdditionalReviewArgs { paths: Some(vec!["seed.txt".into()]), review_ticket: some("T-0634"), output_dir: Some(output_dir.clone()), ..base_args() };
    let ran = home.run_with(&args, vec![answers(PASS)], Raise::Never, &snapshot);
    assert_eq!(ran.exit(), Exit::Rejected, "{}", ran.err);
    assert!(ran.err.contains("대상 저장소 해소 실패") && ran.err.contains("PM 홈을 찾지 못했습니다"), "{}", ran.err);
    assert_eq!((ran.launches, output_dir.exists(), snapshot.join(".project_manager/.local/review_rounds.json").exists()), (0, false, false));
}

/// PM 홈 아닌 저장소의 미등록 linked worktree(리뷰어 대상 설정과 바뀐 `seed.txt`).
fn unregistered_snapshot(home: &ReviewFlow) -> std::path::PathBuf {
    let source = home.flow.tmp.join("source");
    std::fs::create_dir_all(&source).unwrap();
    home.flow.git(&home.flow.tmp, &["init", "-q", source.to_str().unwrap()]);
    std::fs::write(source.join("seed.txt"), "seed\n").unwrap();
    home.flow.git(&source, &["add", "seed.txt"]);
    home.flow.git(&source, &["commit", "-qm", "seed"]);
    let snapshot = home.flow.tmp.join("snapshot");
    home.flow.git(&source, &["worktree", "add", "-q", "-b", "snapshot", snapshot.to_str().unwrap()]);
    std::fs::create_dir_all(snapshot.join(".project_manager")).unwrap();
    std::fs::write(snapshot.join(".project_manager/local.conf"), "additional_reviewer.harness=codex\nadditional_reviewer.model=gpt-test\n").unwrap();
    std::fs::write(snapshot.join("seed.txt"), "changed\n").unwrap();
    snapshot
}

/// Python `test_unregistered_snapshot_no_review_ticket_and_dry_run_do_not_rescue_the_target_repo`·`test_unregistered_snapshot_with_real_ticket_still_fails_loud`·
/// `test_explicit_paths_do_not_rescue_an_unresolvable_anchor` — 미등록 작업 트리는 opt-out·미리보기·실제 티켓·절대 경로 어느 것으로도 풀리지 않는다.
#[test]
fn nothing_rescues_an_unregistered_snapshot() {
    let home = ReviewFlow::new("rs-unreg-more");
    let snapshot = unregistered_snapshot(&home);
    let board = snapshot.join(".project_manager/board/tickets/open");
    std::fs::create_dir_all(&board).unwrap();
    std::fs::write(board.join("T-0634-t.md"), "---\nid: T-0634\ntitle: t\nstatus: open\ntouches:\n  - seed.txt\n---\n# T-0634\n").unwrap();
    let absolute = display(&snapshot.join("seed.txt"));
    for args in [
        AdditionalReviewArgs { paths: Some(vec!["seed.txt".into()]), no_review_ticket: true, ..base_args() },
        AdditionalReviewArgs { paths: Some(vec!["seed.txt".into()]), dry_run: true, ..base_args() },
        AdditionalReviewArgs { ticket: some("T-0634"), ..base_args() },
        AdditionalReviewArgs { paths: Some(vec![absolute.clone()]), no_review_ticket: true, ..base_args() },
    ] {
        let ran = home.run_with(&args, vec![answers(PASS)], Raise::Never, &snapshot);
        assert_eq!(ran.exit(), Exit::Rejected, "{}", ran.err);
        assert!(ran.err.contains("PM 홈을 찾지 못했습니다"), "{}", ran.err);
        assert_eq!(ran.launches, 0);
    }
}

/// Python `test_corrupt_lease_registered_slot_records_no_round_anywhere`·`test_markerless_snapshot_with_corrupt_lease_is_blocked`·
/// `test_delegate_and_review_failure_sets_match_across_three_repo_shapes`(추가 리뷰어 몫)를 바꿔 옮김 — 대여 기록이 깨진 PM 홈의 슬롯은 어디에도
/// 라운드를 남기지 않고 멈춘다(Rust 는 엔진 오류).
#[test]
fn corrupt_lease_slot_records_no_round_anywhere() {
    let home = ReviewFlow::new("rs-lease");
    std::fs::write(home.home().join(".project_manager/.local/worktree-leases.json"), "{깨짐").unwrap();
    for args in [
        AdditionalReviewArgs { paths: Some(vec!["x.py".into()]), review_ticket: some("T-0001"), ..base_args() },
        AdditionalReviewArgs { paths: Some(vec!["x.py".into()]), no_review_ticket: true, ..base_args() },
    ] {
        let ran = home.run_with(&args, vec![answers(PASS)], Raise::Never, &home.flow.tree.clone());
        // Python 은 `대상 저장소 해소 실패 … 슬롯 대여 기록 파일` 거절(종료 1)이고, Rust 는 대여 기록 읽기(앞 티켓)의 형식 오류가 엔진 오류다.
        assert!(ran.engine_error().contains("대여 기록 형식 오류: "), "{}", ran.engine_error());
        assert_eq!(ran.launches, 0);
        assert!(!home.record_path().exists() && !home.flow.tree.join(".project_manager/.local/review_rounds.json").exists());
        assert!(home.raw_rows(None).is_empty());
    }
}

/// 두 번째 대여 슬롯 `work/code_2`(같은 bare 의 작업 트리).
fn second_slot(home: &ReviewFlow) -> std::path::PathBuf {
    let slot = home.home().join("work/code_2");
    home.flow.git(&home.home().join(".repos/code.git"), &["worktree", "add", "-q", "-b", "task/t2", slot.to_str().unwrap(), "main"]);
    let leases = home.home().join(".project_manager/.local/worktree-leases.json");
    let text = std::fs::read_to_string(&leases).unwrap();
    let row = r#"{"slot": "work/code_2", "repo": "code", "session": "t2", "state": "leased", "role": "work", "verify": "none"}"#;
    std::fs::write(&leases, text.replacen("\"leases\": [", &format!("\"leases\": [{row}, "), 1).replace("\"tasks\": [", "\"tasks\": [{\"name\": \"t2\"}, ")).unwrap();
    slot
}

/// Python `test_clean_slot_on_multi_commit_base_is_never_selected_as_changed`·`test_commit_only_change_needs_explicit_anchor_in_multi_slot_home` —
/// 슬롯이 둘이면 작업 트리 변경이 있는 슬롯만 고르고, 커밋만 있는 변경은 고르지 않아 명시 경로(와 base)가 필요하다.
#[test]
fn multi_slot_selection_needs_a_worktree_change_or_an_anchor() {
    let home = ReviewFlow::new("rs-multi");
    let code_2 = second_slot(&home);
    home.flow.git(&code_2, &["commit", "-q", "--allow-empty", "-m", "빈 커밋"]);
    let args = AdditionalReviewArgs { dry_run: true, no_review_ticket: true, ..base_args() };
    let ran = home.run(&args, vec![]);
    assert_eq!(ran.exit(), Exit::Success, "{}", ran.err);
    assert!(provenance(&ran.err).contains(&format!(" · diff_root={} · ", display(&home.flow.tree))), "커밋만 있는 깨끗한 슬롯은 고르지 않는다: {}", ran.err);
    std::fs::write(home.flow.tree.join("x.py"), "x = 1\n").unwrap();
    std::fs::write(code_2.join("x.py"), "x = 3\n").unwrap();
    home.flow.git(&code_2, &["commit", "-q", "-am", "커밋만"]);
    let ran = home.run(&args, vec![]);
    assert_eq!(ran.exit(), Exit::Rejected);
    assert!(ran.err.starts_with("오류: 추가 리뷰 대상 저장소 해소 실패 — 명시 경로에서 diff worktree를 하나로 해소할 수 없습니다."), "{}", ran.err);
    assert!(ran.err.contains("`--base <공통 base ref>`로 기준 커밋을 명시하세요"));
    let anchored = home.run(&AdditionalReviewArgs { paths: Some(vec![display(&code_2.join("x.py"))]), base: "HEAD~1".into(), ..args }, vec![]);
    assert_eq!(anchored.exit(), Exit::Success, "명시 경로와 base 면 돈다: {}", anchored.err);
}

/// Python `test_explicit_anchor_run_has_zero_pre_selection_conf_dependency` — 명시 절대 경로 실행은 엔진 PM 홈 설정을 선택 앞에 읽지 않는다(엔진 홈
/// `local.conf` 가 깨져 있어도 다른 PM 홈 슬롯 대상으로 돈다).
#[test]
fn explicit_anchor_does_not_read_the_engine_conf_before_selection() {
    let engine = ReviewFlow::new("rs-anchor-a");
    let other = ReviewFlow::new("rs-anchor-b");
    let conf = engine.home().join(".project_manager/local.conf");
    std::fs::remove_file(&conf).unwrap();
    std::fs::create_dir_all(&conf).unwrap();
    let ran = engine.run(&AdditionalReviewArgs { paths: Some(vec![display(&other.flow.tree.join("x.py"))]), dry_run: true, ..base_args() }, vec![]);
    assert_eq!(ran.exit(), Exit::Success, "{}", ran.err);
    assert!(provenance(&ran.err).contains(&format!("pm_home={}", display(other.home()))), "{}", ran.err);
}

/// Python `test_standalone_repo_uses_itself_for_both_tools` 의 추가 리뷰어 몫 — PM 홈이 아닌 단독 저장소는 자기 자신이 소유 PM 홈이다.
#[test]
fn standalone_repository_uses_itself() {
    let home = ReviewFlow::new("rs-alone");
    let alone = home.flow.tmp.join("alone");
    std::fs::create_dir_all(alone.join(".project_manager")).unwrap();
    home.flow.git(&home.flow.tmp, &["init", "-q", alone.to_str().unwrap()]);
    std::fs::write(alone.join("a.py"), "a = 1\n").unwrap();
    home.flow.git(&alone, &["add", "a.py"]);
    std::fs::write(alone.join(".project_manager/local.conf"), "additional_reviewer.harness=codex\nadditional_reviewer.model=gpt-test\n").unwrap();
    let ran = home.run(&AdditionalReviewArgs { paths: Some(vec![display(&alone.join("a.py"))]), dry_run: true, ..base_args() }, vec![]);
    assert_eq!(ran.exit(), Exit::Success, "{}", ran.err);
    assert!(provenance(&ran.err).contains(&format!(" · diff_root={} · pm_home={} · ", display(&alone), display(&alone))), "{}", ran.err);
}

/// Python `test_additional_reviewer_invalid_timeout_warning_follows_first_line_provenance` 를 바꿔 옮김(R4-07 D4·D9) — 깨진 하네스 시간 값은
/// 경고 뒤 기본값이 아니라 출처 줄 앞 엔진 오류다.
#[test]
fn broken_harness_timeout_is_an_engine_error() {
    let home = ReviewFlow::new("rs-timeout");
    home.add_conf("harness.codex.wall_timeout=soon");
    let ran = home.run(&AdditionalReviewArgs { dry_run: true, no_review_ticket: true, ..base_args() }, vec![]);
    assert!(ran.engine_error().starts_with("[엔진 오류] "), "{}", ran.engine_error());
    assert!(!ran.err.contains("config provenance"));
}

/// Python `test_review_run_records_raw_in_pm_home_and_unified_query_shows_it`(raw 자리 몫)·`test_additional_reviewer_actual_execution_keeps_same_provenance`·
/// `test_additional_reviewer_same_effective_reviewer_is_quiet_with_provenance` — raw 행은 PM 홈 기록에 surface `additional-reviewer` 로, 출처 줄은 한 줄.
#[test]
fn raw_rows_land_in_the_pm_home_record() {
    let home = ReviewFlow::new("rs-raw");
    let ran = home.run(&AdditionalReviewArgs { review_ticket: some("R-raw"), ..base_args() }, vec![answers(PASS)]);
    assert_eq!(ran.exit(), Exit::Success);
    let rows = home.raw_rows(None);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get("surface").and_then(JValue::as_str), Some("additional-reviewer"));
    assert_eq!(rows[0].get("harness").and_then(JValue::as_str), Some("codex"));
    assert_eq!(ran.err.matches("config provenance").count(), 1);
    assert!(!ran.err.contains("경고: "), "같은 대상이면 조용하다: {}", ran.err);
}
