//! 위임 라운드 사본 준비·돌려받기·조회·놓기의 실제 git 흐름 시험(R4-08, 설계 9.1절 자리 F). 임시 홈은 `support/copy_flow.rs`.

#[path = "support/copy_flow.rs"]
mod copy_flow;
#[path = "support/fake_exec.rs"]
mod fake_exec;

use copy_flow::*;
use pm_core::delegate_rounds::{TicketAbandonResult, TicketCollectResult, TicketCopyPlan};
use pm_infra::delegate_collect::{collect_cluster_copy, collect_ticket_copy};
use pm_infra::delegate_copy_store::{CopyCwd, CopyError};
use pm_infra::delegate_prepare::{abandon_ticket_copy, prepare_cluster_copy, prepare_ticket_copy, AbandonRequest, PrepareRequest};
use pm_infra::delegate_records::ticket_copy_records;
use pm_infra::git::RealGit;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::Command;
// ── 준비 ────────────────────────────────────────────────────────────────

/// 준비는 쓸 수 있는 사본 하나와 읽기 전용 입력(`spec.md`, `rounds/`)을 깔고, board 에 빈 양식을 예약·커밋하고, 기록 행 하나를
/// 남긴다(Python `test_prepare_lays_one_writable_round_and_read_only_inputs`, `test_record_is_owner_only`,
/// `test_single_ticket_prepare_uses_the_same_cluster_keyed_path`).
#[test]
fn prepare_lays_one_writable_round_and_read_only_inputs() {
    let flow = Flow::pool("lay");
    let called = flow.prepare("T-0001", "architect");
    let plan = called.value.unwrap();
    assert_eq!(plan.ordinal, 1);
    assert_eq!(plan.path.file_name().unwrap(), "01-architect.md");
    assert_eq!(plan.cluster, "C-gen");
    let seat = plan.path.parent().unwrap();
    assert!(seat.ends_with(format!("{RUN_ID_MARK}/C-gen/{}/T-0001", plan.run_id)));
    assert_eq!(std::fs::read_to_string(seat.join("spec.md")).unwrap(), spec_text("T-0001", "open"));
    assert_eq!(std::fs::read_to_string(&plan.path).unwrap(), flow.board_round("T-0001", "01-architect.md").unwrap());
    assert!(seat.join("rounds").is_dir());
    #[cfg(unix)]
    {
        assert_eq!(mode(&plan.path), 0o600);
        assert_eq!(mode(&seat.join("spec.md")), 0o400);
        assert_eq!(mode(seat), 0o700);
        assert_eq!(mode(&flow.record_file()), 0o600);
    }
    assert_eq!(flow.board_log()[0], "ticket-prepare C-gen architect");
    let rows = flow.records();
    assert_eq!(rows.len(), 1);
    assert_eq!(row_text(&rows[0], "collected_at"), "null");
    assert_eq!(row_text(&rows[0], "cluster"), "C-gen");
    assert_eq!(row_text(&rows[0], "board_rel"), ".project_manager/board/tickets/rounds/T-0001/01-architect.md");
    assert!(rows[0].get("base_rev").is_none() && rows[0].get("owner_pid").is_none());
    assert!(called.err.contains("ticket prepare: 새 빈 양식 로컬 기록"), "{}", called.err);
    // 기록 줄은 키 정렬·공백 없는 구분자다.
    let line = std::fs::read_to_string(flow.record_file()).unwrap();
    assert!(line.starts_with("{\"board_rel\":") && !line.contains("\": "), "{line}");
}

/// developer·code-reviewer 준비는 슬롯 HEAD 를 `base_rev` 로 남기고, 앞 라운드를 읽기 전용으로 깐다(Python
/// `test_prepare_seeds_the_first_developer_round_without_fence_or_warning`, `test_developer_round_after_reopen_is_prepared`).
#[test]
fn prepare_developer_records_base_rev_and_lays_previous_rounds() {
    let flow = Flow::pool("dev");
    flow.architect_done("T-0001");
    let called = flow.prepare("T-0001", "developer");
    let plan = called.value.unwrap();
    assert_eq!(plan.ordinal, 2);
    let rows = flow.records();
    let head = flow.git(&flow.tree, &["rev-parse", "HEAD"]).trim().to_string();
    assert_eq!(row_text(rows.last().unwrap(), "base_rev"), head);
    let previous = plan.path.parent().unwrap().join("rounds/01-architect.md");
    assert!(std::fs::read_to_string(&previous).unwrap().contains("설계 산출."));
    assert!(!called.err.contains("판정을 세우지 못해") && !called.err.contains("산출 없는 developer 라운드"), "{}", called.err);
    assert_eq!(plan.verification.as_ref().map(|resolved| resolved.value.clone()), Some(Some(pm_core::verify_rules::VerifyValue::None)));
}

/// 상태 거절(blocked, 없는 티켓), draft 의 developer 거절과 architect 허용, 지원하지 않는 역할(Python
/// `test_done_ticket_is_refused_for_prepare`, `test_draft_ticket_allows_architect_only`, `test_researcher_round_prepare_is_refused`,
/// `test_done_ticket_rejection_has_no_board_side_effect`, `test_pre_reservation_rejections_have_no_board_side_effect`).
#[test]
fn prepare_refusals_leave_no_trace() {
    let flow = Flow::pool("refuse");
    let before = flow.state();
    assert_eq!(
        refusal(flow.prepare("T-0003", "architect").value),
        "티켓 라운드 준비는 open/claimed 또는 draft×architect만 허용: T-0003 role=architect currently in blocked/"
    );
    assert_eq!(refusal(flow.prepare("T-0099", "architect").value), "ticket not found: T-0099");
    assert_eq!(refusal(flow.prepare("T-0001", "researcher").value), "티켓 라운드 준비 미지원 역할: researcher");
    assert_eq!(refusal(flow.prepare("T-0001", "additional-reviewer").value), "티켓 라운드 준비 미지원 역할: additional-reviewer");
    assert_eq!(
        refusal(flow.prepare("T-0006", "developer").value),
        "티켓 라운드 준비는 open/claimed 또는 draft×architect만 허용: T-0006 role=developer currently in draft/"
    );
    assert_eq!(flow.state(), before);
    // draft × architect 는 받고 board 커밋은 만들지 않는다(승격이 명세와 함께 커밋한다).
    let called = flow.prepare("T-0006", "architect");
    called.value.unwrap();
    assert_eq!(flow.board_log().len(), 1);
    assert!(flow.git(&flow.board, &["status", "--porcelain"]).contains("tickets/rounds/"));
    assert!(!called.err.contains("ticket prepare:"), "{}", called.err);
}

/// 순번은 티켓 전역이고, 같은 역할을 차례 밖으로 다시 부르면 순서 거절, 고정 수열이 끝나면 종료 거절이다. 수열 밖 요청과 예산
/// 거절은 run-dir 을 남기지 않는다(Python `test_ordinal_is_ticket_global_across_roles`, `test_the_declared_cycle_runs_and_the_next_request_is_refused`,
/// `test_the_budget_is_the_only_round_cap`, `test_budget_rejection_leaves_no_slot_residue`, `test_review_without_the_implementation_round_is_refused`,
/// `test_the_ticket_surface_refuses_an_out_of_order_role_too`, `test_implementation_after_the_fix_round_is_refused`).
#[test]
fn prepare_follows_the_fixed_sequence_and_refuses_out_of_order() {
    let flow = Flow::pool("seq");
    let out_of_order = refusal(flow.prepare("T-0001", "developer").value);
    assert!(out_of_order.starts_with("묶음 라운드 순서 밖 역할 — C-gen · T-0001 다음 라운드는 architect 인데 developer 을 요청했습니다"), "{out_of_order}");
    assert!(flow.copies().is_empty());
    flow.architect_done("T-0001");
    let again = refusal(flow.prepare("T-0001", "architect").value);
    assert!(again.contains("다음 라운드는 developer 인데 architect 을 요청했습니다"), "{again}");
    let plan = flow.prepare("T-0001", "developer").value.unwrap();
    assert_eq!(plan.ordinal, 2);
    flow.fill(&plan.path, "\n구현 산출.\n");
    flow.git(&flow.tree, &["status"]);
    flow.collect(&plan.path).value.unwrap();
    let reviewer = refusal(flow.prepare("T-0001", "developer").value);
    assert!(reviewer.contains("다음 라운드는 code-reviewer 인데 developer 을 요청했습니다"), "{reviewer}");
    assert!(flow.copies().is_empty());
}

/// 묶음 기록이 없으면 준비가 멈추고, 예산이 1 이 아니면 거절이다(Python `test_a_ticket_without_a_record_stops_the_preparation`,
/// `test_the_ticket_surface_without_a_record_stops_too`, `test_a_zero_budget_record_refuses_before_any_reservation`).
#[test]
fn prepare_stops_without_a_cluster_record_or_with_a_bad_budget() {
    let flow = Flow::pool("record");
    let record = flow.board.join("tickets/clusters/C-gen.md");
    let text = std::fs::read_to_string(&record).unwrap();
    std::fs::write(&record, text.replace("architect: 1", "architect: 0")).unwrap();
    assert_eq!(refusal(flow.prepare("T-0001", "architect").value), "묶음 고정 라운드 예산은 architect=1이어야 합니다: C-gen · got=0");
    std::fs::remove_file(&record).unwrap();
    let stopped = refusal(flow.prepare("T-0001", "architect").value);
    assert!(stopped.starts_with("묶음 기록이 없습니다: C-gen — "), "{stopped}");
    assert!(flow.records().is_empty() && flow.copies().is_empty());
}

/// 명세 머리말이 깨지면 크기 1 묶음으로 바꾸지 않고 그 읽기 오류로 끝난다(D3).
#[test]
fn prepare_refuses_a_broken_frontmatter_instead_of_a_size_one_cluster() {
    let flow = Flow::pool("d3");
    let spec = flow.board.join("tickets/open/T-0001-t.md");
    std::fs::write(&spec, spec_text("T-0001", "open").replace("design: done", "estimate: [small")).unwrap();
    let error = refusal(flow.prepare("T-0001", "architect").value);
    assert!(error.starts_with("PM 홈 티켓 머리말 읽기 실패: "), "{error}");
    assert!(!error.contains("C-T-0001"), "{error}");
}

/// 묶음 준비는 run-dir 하나에 멤버마다 자리를 깔고 board 커밋 하나를 만든다. 버린 멤버는 건너뛴다. 멤버 하나가 판정에 걸리면
/// 아무 멤버도 예약하지 않는다(Python `test_cluster_prepare_lays_one_run_dir_with_a_seat_per_ticket`, `test_cluster_prepare_skips_a_discarded_member`,
/// `test_cluster_prepare_reserves_nothing_when_one_member_fails_the_judgment`).
#[test]
fn prepare_cluster_lays_one_run_dir_and_reserves_all_or_nothing() {
    let flow = Flow::pool("cluster");
    let before = flow.state();
    let blocked = flow.call(None, |ctx| {
        let cwd = flow.cwd(ctx)?;
        prepare_cluster_copy(ctx, "C-gen", None, &PrepareRequest { role: "architect", cwd: &cwd, owner_pid: None, reopen_ordinal: None })
    });
    assert!(refusal(blocked.value).contains("T-0003 role=architect currently in blocked/"));
    assert_eq!(flow.state(), before);
    let members = ["T-0001".to_string(), "T-0002".to_string()];
    let called = flow.call(None, |ctx| {
        let cwd = flow.cwd(ctx)?;
        prepare_cluster_copy(ctx, "C-gen", Some(&members), &PrepareRequest { role: "architect", cwd: &cwd, owner_pid: Some(4_000_000), reopen_ordinal: None })
    });
    let plan = called.value.unwrap();
    assert_eq!(plan.rounds.len(), 2);
    assert!(plan.rounds.iter().all(|round| round.path.parent().unwrap().parent().unwrap() == plan.run_dir));
    assert_eq!(flow.board_log().len(), 2);
    assert_eq!(flow.board_log()[0], "ticket-prepare C-gen architect");
    assert!(flow.records().iter().all(|row| row_text(row, "owner_pid") == "4000000"));
}

/// 같은 티켓·역할의 동시 준비 둘은 예산 마지막 자리에서 하나만 통과하고 진 쪽은 run-dir 을 남기지 않는다(Python
/// `test_concurrent_prepares_at_the_budget_boundary_admit_exactly_one`, `test_concurrent_prepare_loser_leaves_no_orphaned_run_dir`,
/// `test_same_ticket_same_role_parallel_runs_get_distinct_ordinals`, `test_the_lock_recheck_refuses_a_racing_prepare`).
#[test]
fn prepare_concurrent_at_the_budget_boundary_admits_exactly_one() {
    let flow = Flow::pool("race");
    let results: Vec<Result<u64, String>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..2)
            .map(|_| scope.spawn(|| flow.prepare("T-0001", "architect").value.map(|plan| plan.ordinal).map_err(|error| error.to_string())))
            .collect();
        handles.into_iter().map(|handle| handle.join().unwrap()).collect()
    });
    let passed: Vec<&u64> = results.iter().filter_map(|result| result.as_ref().ok()).collect();
    assert_eq!(passed, vec![&1], "{results:?}");
    let refused = results.iter().find_map(|result| result.as_ref().err()).unwrap();
    assert!(refused.contains("다음 라운드는 developer 인데 architect 을 요청했습니다"), "{refused}");
    assert_eq!(flow.round_names("T-0001"), vec!["01-architect.md".to_string()]);
    let seats: Vec<String> = flow.copies().into_iter().filter(|path| path.ends_with("T-0001")).collect();
    assert_eq!(seats.len(), 1, "{seats:?}");
}

/// 다시 열기는 순번을 늘리지 않고 board 파일의 지금 바이트를 사본으로 깔고 커밋하지 않는다. 없는 순번·다른 역할은 남는 것 없이
/// 거절이다(Python `test_reopened_round_consumes_no_new_budget_step`, `test_reopening_a_missing_or_mismatched_ordinal_leaves_no_residue`,
/// `test_t0928_prepare_boundaries_reopen_records_nothing`).
#[test]
fn prepare_reopen_uses_the_board_bytes_and_consumes_no_step() {
    let flow = Flow::pool("reopen");
    flow.architect_done("T-0001");
    let before = flow.state();
    assert_eq!(refusal(flow.prepare_with("T-0001", "architect", Some(5)).value), "T-0001: 재개방할 라운드가 없다: T-0001 ordinal=5 (예약된 라운드: 01-architect.md)");
    let mismatch = refusal(flow.prepare_with("T-0001", "developer", Some(1)).value);
    assert!(mismatch.starts_with("T-0001: 재개방 대상의 역할이 다르다: T-0001 ordinal=1 role=architect"), "{mismatch}");
    assert_eq!(flow.state(), before);
    let log = flow.board_log().len();
    let plan = flow.prepare_with("T-0001", "architect", Some(1)).value.unwrap();
    assert_eq!(plan.ordinal, 1);
    assert_eq!(std::fs::read_to_string(&plan.path).unwrap(), flow.board_round("T-0001", "01-architect.md").unwrap());
    assert!(!plan.path.parent().unwrap().join("rounds/01-architect.md").exists());
    assert_eq!(flow.board_log().len(), log);
    // 다시 연 라운드를 그대로 돌려받으면 산출 없음이다.
    let called = flow.collect(&plan.path);
    assert_eq!(called.value.unwrap(), TicketCollectResult { changed: false, sync_ready: true });
    assert!(called.err.starts_with("경고: ticket collect 산출 없음"), "{}", called.err);
}

// ── ignore 규칙 ─────────────────────────────────────────────────────────

/// 풀 슬롯 — bare `info/exclude` 의 규칙이 정본이다. 규칙이 없으면 거절, 슬롯 안 `.gitignore` 의 부정 규칙이 정본을 뒤집으면 거절,
/// 추적된 중첩 `.gitignore` 는 판정 입력이 아니다(Python `test_prepare_accepts_a_pool_slot_ignored_by_the_bare_exclude`,
/// `test_prepare_refuses_a_pool_slot_whose_bare_exclude_lacks_the_rule`, `test_pool_slot_judgment_ignores_a_tracked_nested_gitignore`,
/// `test_prepare_refuses_a_pool_slot_whose_copy_root_is_not_actually_ignored`, `test_ignore_rejection_leaves_no_board_round_or_record_row`).
#[test]
fn prepare_pool_slot_ignore_canon_is_the_bare_exclude() {
    let flow = Flow::pool("pool-ignore");
    let exclude = flow.home.join(".repos/code.git/info/exclude");
    std::fs::write(&exclude, "").unwrap();
    std::fs::create_dir_all(flow.tree.join(".project_manager")).unwrap();
    std::fs::write(flow.tree.join(".project_manager/.gitignore"), ".local/\n").unwrap();
    flow.git(&flow.tree, &["add", "-A"]);
    flow.git(&flow.tree, &["commit", "-qm", "nested ignore"]);
    let before = flow.state();
    let missing = refusal(flow.prepare("T-0001", "architect").value);
    assert!(missing.starts_with("사본 루트를 숨기는 ignore 규칙이 이 풀의 bare 에 없음 — "), "{missing}");
    assert_eq!(flow.state(), before);
    std::fs::write(&exclude, "/.project_manager/.local/\n").unwrap();
    std::fs::write(flow.tree.join(".project_manager/.gitignore"), "!.local/\n").unwrap();
    let negated = refusal(flow.prepare("T-0001", "architect").value);
    assert!(negated.starts_with("사본 루트가 이 슬롯에서 실제로 무시되지 않음 — "), "{negated}");
    std::fs::write(flow.tree.join(".project_manager/.gitignore"), ".local/\n").unwrap();
    flow.prepare("T-0001", "architect").value.unwrap();
}

/// 임베드 구성 — 정본은 추적되는 `.project_manager/.gitignore` 다. 규칙이 없으면 거절, 추적 안 된 정본은 거절, 정본 밖 출처는
/// 거절(Python `test_slot_without_tracked_ignore_rule_is_refused`, `test_embed_shape_ignore_canon_and_message_are_unchanged`).
#[test]
fn prepare_embed_ignore_canon_is_the_tracked_gitignore() {
    let flow = Flow::embed("embed-ignore");
    flow.prepare("T-0001", "architect").value.unwrap();
    let ignore = flow.home.join(".project_manager/.gitignore");
    flow.git(&flow.home, &["rm", "-q", "--cached", ".project_manager/.gitignore"]);
    let untracked = refusal(flow.prepare("T-0002", "architect").value);
    assert!(untracked.starts_with("사본 루트를 숨기는 `.project_manager/.gitignore` 규칙이 untracked 상태 — "), "{untracked}");
    std::fs::write(&ignore, "").unwrap();
    assert_eq!(
        refusal(flow.prepare("T-0002", "architect").value),
        "사본 루트가 git 무시 대상이 아님 — `.project_manager/.gitignore` 의 `.local/` 규칙을 복원하라"
    );
    std::fs::write(flow.home.join(".gitignore"), "work/\n.repos/\n.project_manager/board/\n.project_manager/.local/\n").unwrap();
    let outside = refusal(flow.prepare("T-0002", "architect").value);
    assert!(outside.starts_with("사본 루트를 숨기는 ignore 규칙이 정본 위치(`.project_manager/.gitignore`) 밖 출처 — tracked 비정본 위치 유래") || outside.contains("로컬 전용 소스 유래"), "{outside}");
}

// ── 돌려받기 ────────────────────────────────────────────────────────────

/// 채운 사본은 board 라운드를 교체·커밋하고 기록에 돌려받음 행을 남기고 run-dir 을 닫는다. 같은 사본을 다시 돌려받으면 거절이다
/// (Python `test_collect_replaces_board_round_and_closes_the_run`, `test_closed_run_cannot_be_collected_again`(글은 D7)).
#[test]
fn collect_replaces_the_board_round_and_closes_the_run() {
    let flow = Flow::pool("collect");
    let plan = flow.prepare("T-0001", "architect").value.unwrap();
    flow.fill(&plan.path, "\n설계 산출.\n");
    let filled = std::fs::read_to_string(&plan.path).unwrap();
    assert_eq!(flow.collect(&plan.path).value.unwrap(), TicketCollectResult { changed: true, sync_ready: true });
    assert_eq!(flow.board_round("T-0001", "01-architect.md").unwrap(), filled);
    assert_eq!(flow.board_log()[0], "ticket-collect T-0001 architect");
    let rows = flow.records();
    assert_eq!(rows.len(), 2);
    assert_ne!(row_text(&rows[1], "collected_at"), "null");
    assert!(flow.copies().is_empty(), "{:?}", flow.copies());
    assert_eq!(refusal(flow.collect(&plan.path).value), format!("이미 돌려받은 준비입니다: {}", plan.path.display()));
}

/// 빈 양식 그대로는 경고 뒤 (거짓, 참)이고 board·run-dir 은 그대로다. CRLF 로 돌아온 같은 빈 양식도 산출 없음이다(Python
/// `test_unedited_seed_warns_keeps_run_dir_and_leaves_board_untouched`, `test_crlf_slot_round_is_still_judged_unedited`).
#[test]
fn collect_of_an_unedited_seed_warns_and_keeps_everything() {
    let flow = Flow::pool("seed");
    let plan = flow.prepare("T-0001", "architect").value.unwrap();
    let before = flow.state();
    let called = flow.collect(&plan.path);
    assert_eq!(called.value.unwrap(), TicketCollectResult { changed: false, sync_ready: true });
    assert!(called.err.starts_with("경고: ticket collect 산출 없음 — 준비가 만든 라운드 빈 양식 그대로입니다: ticket=T-0001 01-architect.md · run-dir 을 유지합니다: "), "{}", called.err);
    assert_eq!(flow.state(), before);
    let seed = std::fs::read_to_string(&plan.path).unwrap();
    std::fs::write(&plan.path, seed.replace('\n', "\r\n")).unwrap();
    assert!(!flow.collect(&plan.path).value.unwrap().changed);
}

/// 준비하지 않은 경로, 다른 자리를 가리키는 경로, 링크 마디는 읽기 전에 거절이다(Python `test_unprepared_path_is_refused_before_any_read`,
/// `test_collect_refuses_a_row_whose_binding_does_not_match_the_path`, `test_symlinked_copy_root_is_refused`, `test_symlink_round_file_is_refused`).
#[test]
fn collect_refuses_paths_the_record_does_not_authorize() {
    let flow = Flow::pool("authorize");
    // 사본 경로는 아래 링크 마디 갈래(Unix 만)가 쓴다.
    #[cfg_attr(not(unix), allow(unused_variables))]
    let plan = flow.prepare("T-0001", "architect").value.unwrap();
    let stranger = flow.tree.join("x.md");
    std::fs::write(&stranger, "x").unwrap();
    let unprepared = refusal(flow.collect(&stranger).value);
    assert!(unprepared.starts_with("위임 라운드 기록에 준비 기록 없음: "), "{unprepared}");
    #[cfg(unix)]
    {
        let seat = plan.path.parent().unwrap();
        let moved = seat.with_file_name("moved");
        std::fs::rename(seat, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, seat).unwrap();
        let linked = refusal(flow.collect(&plan.path).value);
        assert!(linked.starts_with("위임 라운드 기록에 준비 기록 없음: ") || linked.starts_with("티켓 라운드 사본 경로 symlink/비-directory 거부: "), "{linked}");
        std::fs::remove_file(seat).unwrap();
        std::fs::rename(&moved, seat).unwrap();
        let round = seat.join("01-architect.md");
        let target = seat.join("real.md");
        std::fs::rename(&round, &target).unwrap();
        std::os::unix::fs::symlink(&target, &round).unwrap();
        let file_link = refusal(flow.collect(&plan.path).value);
        assert!(file_link.starts_with("위임 라운드 기록에 준비 기록 없음: ") || file_link.starts_with("티켓 라운드 사본 읽기 실패: "), "{file_link}");
    }
}

/// 기록 행이 깨진 줄은 경고 뒤 건너뛰고 다른 run 은 그대로 돌려받는다(Python `test_corrupt_record_lines_are_skipped_loudly_without_losing_other_runs`).
#[test]
fn collect_skips_corrupt_record_lines_loudly() {
    let flow = Flow::pool("corrupt");
    let plan = flow.prepare("T-0001", "architect").value.unwrap();
    let mut text = std::fs::read_to_string(flow.record_file()).unwrap();
    text.insert_str(0, "{broken\n");
    std::fs::write(flow.record_file(), text).unwrap();
    flow.fill(&plan.path, "\n설계.\n");
    let called = flow.collect(&plan.path);
    assert!(called.value.unwrap().changed);
    assert!(called.err.contains("경고: 위임 라운드 기록 손상 행 건너뜀: "), "{}", called.err);
}

/// 놓은 준비는 돌려받지 않는다(Python `test_collect_refuses_an_abandoned_reservation`).
#[test]
fn collect_refuses_an_abandoned_reservation() {
    let flow = Flow::pool("abandoned");
    let plan = flow.prepare("T-0001", "architect").value.unwrap();
    flow.abandon(&plan.path, true, None, None).value.unwrap();
    assert_eq!(refusal(flow.collect(&plan.path).value), format!("이미 포기된 준비는 돌려받을 수 없습니다: {}", plan.path.display()));
}

/// developer 산출은 돌려받기가 슬롯에 티켓 제목 커밋을 만든다. 검증이 정해지지 않았으면 아무것도 바꾸지 않고 멈춘다(Python
/// `test_developer_collect_commits_in_a_pool_slot`, `test_unset_verification_stops_collect_without_touching_anything`,
/// `test_developer_collect_without_regression_section_passes_when_verification_is_none`, `test_collect_of_a_round_without_verify_rows_is_unchanged`).
#[test]
fn collect_developer_commits_in_the_pool_slot() {
    let flow = Flow::pool("commit");
    flow.architect_done("T-0001");
    let plan = flow.prepare("T-0001", "developer").value.unwrap();
    flow.fill(&plan.path, "\n구현 보고.\n");
    std::fs::write(flow.tree.join("x.py"), "x = 2\n").unwrap();
    flow.set_verify(None);
    let before = flow.state();
    let stop = refusal(flow.collect(&plan.path).value);
    assert!(stop.starts_with("developer 라운드 돌려받기 멈춤: 검증 방법이 정해지지 않았습니다(저장소 code). `pm-config verify code none`"), "{stop}");
    assert_eq!(flow.state(), before);
    flow.set_verify(Some("none"));
    let called = flow.collect(&plan.path);
    assert!(called.value.unwrap().changed);
    assert_eq!(flow.git(&flow.tree, &["log", "-1", "--format=%s"]).trim(), "제목 T-0001");
    // 제품은 OS 구분자로 맞춘 슬롯 경로를 싣는다(Windows 에서 `work/code_1` 로 붙인 시험 경로의 `/` 는 `\` 가 된다).
    let slot: PathBuf = flow.tree.components().collect();
    assert_eq!(called.out, format!("슬롯 커밋: T-0001 — 제목 T-0001 ({})\n", slot.display()));
    assert_eq!(flow.git(&flow.tree, &["status", "--porcelain"]), "");
}

/// 임베드·단일 clone 은 PM 홈에서 커밋하고, 슬롯 풀을 운영하는 PM 홈을 `--cwd` 로 받으면 거절한다(Python
/// `test_developer_collect_commits_in_an_embed_single_clone`, `test_developer_collect_refuses_a_pool_operating_pm_home_as_cwd`,
/// `test_pool_operating_pm_home_refusal_names_a_prescription_when_no_slot_exists`).
#[test]
fn collect_developer_commit_tree_follows_the_shape() {
    let flow = Flow::embed("embed-commit");
    flow.architect_done("T-0001");
    let plan = flow.prepare("T-0001", "developer").value.unwrap();
    flow.fill(&plan.path, "\n구현.\n");
    std::fs::write(flow.home.join("app.txt"), "a\n").unwrap();
    let called = flow.collect(&plan.path);
    assert!(called.value.unwrap().changed, "{}", called.err);
    assert_eq!(flow.git(&flow.home, &["log", "-1", "--format=%s"]).trim(), "제목 T-0001");
    // 같은 홈에 슬롯 풀(bare 와 슬롯 없음)을 두면 PM 홈은 커밋 트리가 아니다.
    flow.git(&flow.tmp, &["init", "-q", "--bare", flow.home.join(".repos/app.git").to_str().unwrap()]);
    let plan = flow.call(None, |ctx| {
        let cwd = flow.cwd(ctx).unwrap();
        // 다른 티켓의 architect·developer 를 거쳐 developer 사본을 만든다.
        let architect = prepare_ticket_copy(ctx, "T-0002", &PrepareRequest { role: "architect", cwd: &cwd, owner_pid: None, reopen_ordinal: None }).unwrap();
        architect
    });
    flow.fill(&plan.value.path, "\n설계.\n");
    flow.collect(&plan.value.path).value.unwrap();
    let developer = flow.prepare("T-0002", "developer").value.unwrap();
    flow.fill(&developer.path, "\n구현.\n");
    let refused = refusal(flow.collect(&developer.path).value);
    assert!(refused.starts_with("developer 라운드 돌려받기 거부 — --cwd 가 슬롯 풀을 운영하는 PM 홈입니다"), "{refused}");
    assert!(refused.contains("에는 아직 슬롯이 없습니다 — `pm-config worktree add app --user-ack app` 로 슬롯을 만드세요"), "{refused}");
}

/// 검증이 명령이면 `## 회귀` 절의 커맨드가 적용 명령과 같고 결과가 `rc=0` 이어야 하고, architect 계약 명령이 초록이어야 한다.
/// 계약 없는 architect 산출은 명령 검증에서 거절이다(Python `test_developer_collect_requires_an_exact_green_full_regression_record`, `test_developer_seed_states_the_two_line_regression_rule`,
/// `test_developer_collect_refuses_when_an_architect_required_test_is_red`, `test_architect_collect_requires_a_contract_only_for_command_verification`,
/// `test_developer_prepare_requires_the_architect_test_contract`, `test_developer_collect_accepts_exact_record_without_reexecuting_full`).
#[cfg(unix)]
#[test]
fn collect_developer_checks_the_contract_command_and_the_regression_record() {
    let flow = Flow::pool("command");
    let probe = flow.tmp.join("probe.sh");
    fake_exec::write_executable(&probe, "#!/bin/sh\nif [ -f marker.txt ]; then echo 'test result: ok. 2 passed'; exit 0; fi\necho 'test result: FAILED. 0 passed'; exit 1\n");
    let verify = flow.tmp.join("full.sh");
    fake_exec::write_executable(&verify, "#!/bin/sh\nexit 0\n");
    flow.set_verify(Some(&format!("command: {}", verify.display())));
    let architect = flow.prepare("T-0001", "architect").value.unwrap();
    flow.fill(&architect.path, "\n설계.\n");
    let refused = refusal(flow.collect(&architect.path).value);
    assert!(refused.starts_with("architect 라운드 돌려받기 거부 — 검증 방법이 명령 실행이라(저장소 code) 설계 계약이 필요합니다."), "{refused}");
    let seed = std::fs::read_to_string(&architect.path).unwrap();
    let contract = format!(
        "```pm-architect-tests-v1\n{{\"version\":1,\"tests\":[{{\"id\":\"AT-001\",\"target\":\"tests/test_x.py\",\"command\":\"{}\",\"expected\":\"test result: ok. 1 passed\",\"negative\":\"<worktree> 가 없으면 실패\"}}]}}\n```\n",
        probe.display()
    );
    let skeleton_start = seed.find("```pm-architect-tests-v1").unwrap();
    let skeleton_end = seed[skeleton_start + 3..].find("```\n").unwrap() + skeleton_start + 3 + 4;
    std::fs::write(&architect.path, format!("{}{contract}{}", &seed[..skeleton_start], &seed[skeleton_end..])).unwrap();
    flow.collect(&architect.path).value.unwrap();
    let developer = flow.prepare("T-0001", "developer").value.unwrap();
    let form = std::fs::read_to_string(&developer.path).unwrap();
    assert!(form.contains(&format!("- 커맨드: `command: {}`", verify.display())) || form.contains(&format!("- 커맨드: `{}`", verify.display())), "{form}");
    flow.fill(&developer.path, "\n구현.\n");
    let red = refusal(flow.collect(&developer.path).value);
    assert!(red.starts_with("developer 라운드 돌려받기 거부 — architect 필수 테스트 AT-001 green이 아닙니다: "), "{red}");
    std::fs::write(flow.tree.join("marker.txt"), "m\n").unwrap();
    let record = refusal(flow.collect(&developer.path).value);
    assert!(record.contains("developer 전체 회귀 결과를 placeholder가 아닌 실값으로 기록해야 합니다") || record.contains("rc=0"), "{record}");
    let text = std::fs::read_to_string(&developer.path).unwrap();
    let filled = text.replace("<rc=0 · 실행 결과 요약>", "rc=0 · 통과").replace("- 결과: <", "- 결과: rc=0 · 통과 <");
    std::fs::write(&developer.path, filled).unwrap();
    let called = flow.collect(&developer.path);
    assert!(called.value.unwrap().changed, "{}", called.err);
}

// ── 도중 실패 뒤 다시 실행(D5·D7) ────────────────────────────────────────

/// 돌려받음 행을 교체 앞에 덧붙인다 — 기록 덧붙이기가 실패하면 board 는 바뀌지 않고, 고친 뒤 다시 실행이 처음부터 끝낸다. 놓기는
/// 돌려받은 행을 거절해 돌려받은 산출을 지우는 길이 없다(Python 결함 재현: 교체 뒤 기록 실패면 다시 실행이 "산출 없음" 이고 놓기가
/// 산출을 지운다, D5).
#[cfg(unix)]
#[test]
fn collect_record_failure_before_the_replacement_reruns_from_scratch() {
    let flow = Flow::pool("d5-record");
    let plan = flow.prepare("T-0001", "architect").value.unwrap();
    flow.fill(&plan.path, "\n설계 산출.\n");
    let seed = flow.board_round("T-0001", "01-architect.md").unwrap();
    let log = flow.board_log();
    let record = flow.record_file();
    let mut permissions = std::fs::metadata(&record).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o400);
    std::fs::set_permissions(&record, permissions).unwrap();
    let failed = refusal(flow.collect(&plan.path).value);
    assert!(failed.starts_with("위임 라운드 기록 append 실패: "), "{failed}");
    assert_eq!(flow.board_round("T-0001", "01-architect.md").unwrap(), seed);
    assert_eq!(flow.board_log(), log);
    let mut permissions = std::fs::metadata(&record).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o600);
    std::fs::set_permissions(&record, permissions).unwrap();
    assert!(flow.collect(&plan.path).value.unwrap().changed);
    assert!(flow.board_round("T-0001", "01-architect.md").unwrap().contains("설계 산출."));
    assert_eq!(refusal(flow.abandon(&plan.path, true, None, None).value), format!("이미 돌려받은 준비는 포기할 수 없습니다: {}", plan.path.display()));
    assert!(flow.board_round("T-0001", "01-architect.md").unwrap().contains("설계 산출."));
}

/// 교체·동기 뒤 슬롯 커밋에서 멈추면 티켓 자리가 남고, 같은 사본을 다시 돌려받으면 남은 정리(커밋, 자리 지우기)를 끝낸다. 그다음
/// 다시 부르면 이미 돌려받은 준비라는 거절이다(D5·D7. Python 은 run-dir 을 커밋 앞에 지워 다시 실행이 경로 검사 오류였다).
#[test]
fn collect_resumes_the_leftover_cleanup_after_a_slot_commit_failure() {
    let flow = Flow::pool("d5-commit");
    flow.architect_done("T-0001");
    let plan = flow.prepare("T-0001", "developer").value.unwrap();
    flow.fill(&plan.path, "\n구현 보고.\n");
    std::fs::write(flow.tree.join("x.py"), "x = 3\n").unwrap();
    let gitdir = flow.home.join(".repos/code.git/worktrees/code_1");
    std::fs::write(gitdir.join("index.lock"), "").unwrap();
    let failed = refusal(flow.collect(&plan.path).value);
    assert!(failed.starts_with("git add -A 실패: "), "{failed}");
    assert!(flow.board_round("T-0001", "02-developer.md").unwrap().contains("구현 보고."));
    assert_eq!(flow.board_log()[0], "ticket-collect T-0001 developer");
    assert!(plan.path.exists(), "티켓 자리가 남아야 다시 실행이 이어 간다");
    std::fs::remove_file(gitdir.join("index.lock")).unwrap();
    let resumed = flow.collect(&plan.path);
    assert_eq!(resumed.value.unwrap(), TicketCollectResult { changed: true, sync_ready: true });
    assert!(resumed.err.ends_with(&format!("ticket collect: 앞선 돌려받기의 남은 정리를 마쳤습니다: {}\n", plan.path.display())), "{}", resumed.err);
    assert_eq!(flow.git(&flow.tree, &["log", "-1", "--format=%s"]).trim(), "제목 T-0001");
    assert!(!plan.path.exists());
    assert_eq!(flow.records().iter().filter(|row| row_text(row, "collected_at") != "null").count(), 2);
    assert_eq!(refusal(flow.collect(&plan.path).value), format!("이미 돌려받은 준비입니다: {}", plan.path.display()));
}

/// 슬롯 커밋에서 멈춘 뒤 사본 파일만 없어져도(자리의 명세·앞 라운드는 남음) 다시 돌려받기가 사본 읽기·판정·교체를 건너뛰고 슬롯
/// 커밋과 자리 지우기를 끝낸다. 그다음 호출은 이미 돌려받은 준비라는 거절이다(F-003, 설계 5.5절 2).
#[test]
fn collect_resumes_when_the_copy_is_gone_but_the_seat_is_left() {
    let flow = Flow::pool("copy-gone");
    flow.architect_done("T-0001");
    let plan = flow.prepare("T-0001", "developer").value.unwrap();
    flow.fill(&plan.path, "\n구현 보고.\n");
    std::fs::write(flow.tree.join("x.py"), "x = 4\n").unwrap();
    let lock = flow.home.join(".repos/code.git/worktrees/code_1/index.lock");
    std::fs::write(&lock, "").unwrap();
    assert!(refusal(flow.collect(&plan.path).value).starts_with("git add -A 실패: "));
    std::fs::remove_file(&lock).unwrap();
    let landed = flow.board_round("T-0001", "02-developer.md").unwrap();
    std::fs::remove_file(&plan.path).unwrap();
    assert!(plan.path.with_file_name("spec.md").exists());
    let resumed = flow.collect(&plan.path);
    assert_eq!(resumed.value.unwrap(), TicketCollectResult { changed: true, sync_ready: true });
    assert!(resumed.err.ends_with(&format!("ticket collect: 앞선 돌려받기의 남은 정리를 마쳤습니다: {}\n", plan.path.display())), "{}", resumed.err);
    assert_eq!(flow.git(&flow.tree, &["log", "-1", "--format=%s"]).trim(), "제목 T-0001");
    assert_eq!(flow.git(&flow.tree, &["status", "--porcelain"]), "");
    assert_eq!(flow.board_round("T-0001", "02-developer.md").unwrap(), landed);
    assert!(!plan.path.parent().unwrap().exists());
    assert_eq!(refusal(flow.collect(&plan.path).value), format!("이미 돌려받은 준비입니다: {}", plan.path.display()));
}

/// 다시 실행이 아니면 사본이 없을 때 사본 읽기 실패 거절은 그대로다(F-003 의 경계).
#[test]
fn collect_without_the_copy_is_still_a_read_refusal_when_not_resuming() {
    let flow = Flow::pool("copy-missing");
    let plan = flow.prepare("T-0001", "architect").value.unwrap();
    std::fs::remove_file(&plan.path).unwrap();
    let before = flow.state();
    assert!(refusal(flow.collect(&plan.path).value).starts_with("티켓 라운드 사본 읽기 실패: "));
    assert_eq!(flow.state(), before);
}

/// 묶음 run-dir 돌려받기 — 채운 자리는 교체하고 빈 양식 자리는 경고로 남긴다. 기록이 인가하지 않은 run 은 거절이다(Python
/// `test_run_dir_collect_replaces_every_filled_round_and_closes_the_run`, `test_run_dir_collect_warns_per_ticket_when_one_seat_is_still_the_seed`,
/// `test_run_dir_collect_refuses_when_no_uncollected_row_matches`).
#[test]
fn collect_cluster_run_dir_handles_each_seat_independently() {
    let flow = Flow::pool("run-dir");
    let members = ["T-0001".to_string(), "T-0002".to_string()];
    let plan = flow
        .call(None, |ctx| {
            let cwd = flow.cwd(ctx)?;
            prepare_cluster_copy(ctx, "C-gen", Some(&members), &PrepareRequest { role: "architect", cwd: &cwd, owner_pid: None, reopen_ordinal: None })
        })
        .value
        .unwrap();
    flow.fill(&plan.rounds[0].path, "\n설계.\n");
    let called = flow.call(None, |ctx| {
        let cwd = flow.cwd(ctx)?;
        collect_cluster_copy(ctx, &plan.run_dir, &cwd)
    });
    let outcomes = called.value.unwrap();
    assert_eq!(outcomes.len(), 2);
    assert!(outcomes[0].result.as_ref().unwrap().changed);
    assert!(!outcomes[1].result.as_ref().unwrap().changed);
    assert!(called.err.contains("ticket=T-0002 01-architect.md"), "{}", called.err);
    flow.fill(&plan.rounds[1].path, "\n설계 둘.\n");
    let second = flow.call(None, |ctx| collect_cluster_copy(ctx, &plan.run_dir, &flow.cwd(ctx)?)).value.unwrap();
    assert_eq!(second.len(), 1);
    assert!(!plan.run_dir.exists());
    let none = refusal(flow.call(None, |ctx| collect_cluster_copy(ctx, &plan.run_dir, &flow.cwd(ctx)?)).value);
    assert!(none.starts_with("위임 라운드 기록에 이 run 의 돌려받지 않은 준비가 없습니다: "), "{none}");
}

// ── 놓기 ────────────────────────────────────────────────────────────────

/// 종료 증거가 없으면 세 자산을 그대로 두고 거절하고, `--assume-dead` 는 최대 순번 board 파일을 지우고 run-dir·기록을 닫는다.
/// 다시 실행은 남은 일 없이 수렴이고, 같은 순번을 다시 준비할 수 있다(Python `test_abandon_without_evidence_is_refused_and_leaves_all_three_assets`,
/// `test_evidence_refusal_message_carries_the_reservation_coordinates`, `test_abandon_closes_all_three_kill_residue_assets`,
/// `test_abandon_lets_reprepare_reuse_the_same_ordinal`, `test_converged_abandon_is_idempotent`, `test_t0928_recorded_seed_stays_pending_and_can_be_abandoned`).
#[test]
fn abandon_needs_evidence_then_closes_the_three_assets() {
    let flow = Flow::pool("abandon");
    let plan = flow.prepare("T-0001", "architect").value.unwrap();
    let before = flow.state();
    let refused = refusal(flow.abandon(&plan.path, false, None, None).value);
    assert!(refused.starts_with("이 예약에는 종료 증거가 없습니다(위임 라운드 기록 행에 owner_pid 없음) — run 이 끝났음을 확인했다면 --assume-dead 로 다시 부르세요: ticket=T-0001 · role=architect · ordinal=1 · prepared_at="), "{refused}");
    assert_eq!(flow.state(), before);
    let result = flow.abandon(&plan.path, true, None, None).value.unwrap();
    assert_eq!(result, TicketAbandonResult { changed: true, sync_ready: true, board_removed: true, run_dir_removed: true, converged: true });
    assert!(flow.board_round("T-0001", "01-architect.md").is_none());
    assert_eq!(flow.board_log()[0], "ticket-abandon T-0001 architect");
    let again = flow.abandon(&plan.path, true, None, None).value.unwrap();
    assert_eq!(again, TicketAbandonResult { changed: false, sync_ready: false, board_removed: true, run_dir_removed: true, converged: true });
    assert_eq!(flow.prepare("T-0001", "architect").value.unwrap().ordinal, 1);
}

/// 산출이 있는 사본은 선언 없이 놓지 않는다. 선언 둘은 함께 줄 수 없고, 폐기 사유는 비지 않은 한 줄이다. 대체 순번은 1 이상이고
/// 자기 자신이 아니고 있는 순번이어야 한다(Python `test_abandon_refuses_a_round_with_real_output`, `test_the_two_disposal_declarations_are_mutually_exclusive`,
/// `test_discard_reason_must_be_one_non_empty_line`, `test_self_reference_is_rejected_even_when_seed_is_intact`,
/// `test_superseded_by_value_below_one_is_rejected_before_record_write`, `test_discard_without_any_declaration_is_still_refused`).
#[test]
fn abandon_declarations_are_checked_before_any_write() {
    let flow = Flow::pool("declare");
    let plan = flow.prepare("T-0001", "architect").value.unwrap();
    flow.fill(&plan.path, "\n산출.\n");
    let before = flow.state();
    let output = refusal(flow.abandon(&plan.path, true, None, None).value);
    assert!(output.starts_with("산출이 있어 포기할 수 없습니다(빈 양식 그대로가 아님) — "), "{output}");
    assert!(refusal(flow.abandon(&plan.path, true, Some(2), Some("x")).value).starts_with("처분 선언은 하나여야 합니다 — "));
    for reason in ["", "a\nb", "  "] {
        let text = refusal(flow.abandon(&plan.path, true, None, Some(reason)).value);
        assert!(text.starts_with("폐기 사유는 비어 있지 않은 한 줄이어야 합니다: --discard-reason="), "{text}");
    }
    assert!(refusal(flow.abandon(&plan.path, true, Some(1), None).value).starts_with("대체 라운드 ordinal 이 올바르지 않습니다(자기 자신이거나 1 미만): --superseded-by=1"));
    assert!(refusal(flow.abandon(&plan.path, true, Some(0), None).value).starts_with("대체 라운드 ordinal 이 올바르지 않습니다"));
    let absent = refusal(flow.abandon(&plan.path, true, Some(4), None).value);
    assert_eq!(absent, "대체 라운드가 존재하지 않습니다 — 없는 ordinal 을 대체본으로 대지 않습니다: --superseded-by=4 · ticket=T-0001 · 준비된 순번=[1]");
    assert_eq!(flow.state(), before);
}

/// 폐기 선언은 순번과 무관하게 board 파일을 보존하고 사본 산출을 옮긴 뒤 엔진 표시 줄을 붙인다. 그 단계는 차지한 채다(Python
/// `test_discard_moves_the_output_into_the_board_round_and_marks_it`).
#[test]
fn abandon_discard_moves_the_output_and_marks_the_board_round() {
    let flow = Flow::pool("discard");
    let plan = flow.prepare("T-0001", "architect").value.unwrap();
    flow.fill(&plan.path, "\n버릴 산출.\n");
    let called = flow.abandon(&plan.path, true, None, Some("잘못된 방향"));
    let result = called.value.unwrap();
    assert!(result.converged && !result.board_removed && result.run_dir_removed, "{result:?}");
    assert!(called.err.starts_with("[pm-delegate] 폐기-확인: 이 라운드를 폐기합니다 — ticket=T-0001 role=architect ordinal=1 · 사유=잘못된 방향"), "{}", called.err);
    let board = flow.board_round("T-0001", "01-architect.md").unwrap();
    assert!(board.contains("버릴 산출.") && board.contains("pm-review-refused"), "{board}");
    assert_eq!(row_text(flow.records().last().unwrap(), "discard_reason"), "잘못된 방향");
    assert!(refusal(flow.prepare("T-0001", "architect").value).contains("다음 라운드는 developer 인데 architect 을 요청했습니다"));
}

/// 사본과 board 파일이 둘 다 없으면 폐기 선언으로 기록만 닫는다(Python `test_discard_converges_when_both_artifacts_are_gone`).
#[test]
fn abandon_with_both_assets_gone_needs_a_discard_reason() {
    let flow = Flow::pool("gone");
    let plan = flow.prepare("T-0001", "architect").value.unwrap();
    std::fs::remove_dir_all(plan.path.parent().unwrap().parent().unwrap()).unwrap();
    std::fs::remove_file(flow.rounds_dir("T-0001").join("01-architect.md")).unwrap();
    let refused = refusal(flow.abandon(&plan.path, true, None, None).value);
    assert!(refused.starts_with("슬롯 사본도 board 라운드 파일도 없어 지울 자산이 없습니다 — "), "{refused}");
    let result = flow.abandon(&plan.path, true, None, Some("커밋 전 사고")).value.unwrap();
    assert!(result.converged && result.board_removed && result.run_dir_removed, "{result:?}");
}

/// 살아 있는 `owner_pid` 는 놓지 않고(명시 확인만 우회), 끝난 pid 는 확인 없이 놓는다(Python
/// `test_live_owner_pid_refusal_leaves_the_three_assets_unchanged`, `test_live_owner_pid_is_overridable_only_by_explicit_confirmation`,
/// `test_dead_owner_pid_needs_no_explicit_confirmation`).
/// 끝나고 거둔 자식의 pid. 자식은 이 시험 실행 파일(`--list`)이라 OS 명령에 기대지 않는다. Windows 는 핸들을 놓은 뒤에도 프로세스
/// 개체가 잠깐 남아 열리므로 없음으로 읽힐 때까지 기다린다(`raw_output` 의 pid 시험과 같은 방식).
fn reaped_child_pid() -> u32 {
    let mut child = Command::new(std::env::current_exe().unwrap()).arg("--list").stdout(std::process::Stdio::null()).spawn().unwrap();
    let pid = child.id();
    child.wait().unwrap();
    drop(child);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while pm_infra::raw_output::pid_is_alive(Some(&pm_pycompat::pyjson::JValue::Int(pid.into()))).unwrap() {
        assert!(std::time::Instant::now() < deadline, "거둔 자식의 pid 가 5초 안에 없음으로 읽히지 않았다");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    pid
}

#[test]
fn abandon_follows_the_owner_pid() {
    let flow = Flow::pool("owner");
    let prepare = |pid: u32| {
        flow.call(None, |ctx| {
            let cwd = flow.cwd(ctx)?;
            prepare_ticket_copy(ctx, "T-0001", &PrepareRequest { role: "architect", cwd: &cwd, owner_pid: Some(pid), reopen_ordinal: None })
        })
        .value
        .unwrap()
    };
    let live = prepare(std::process::id());
    let before = flow.state();
    let refused = refusal(flow.abandon(&live.path, false, None, None).value);
    assert!(refused.starts_with(&format!("준비를 소유한 프로세스가 실행 중이라 포기하지 않습니다 — pid={}", std::process::id())), "{refused}");
    assert_eq!(flow.state(), before);
    flow.abandon(&live.path, true, None, None).value.unwrap();
    let dead = prepare(reaped_child_pid());
    assert!(flow.abandon(&dead.path, false, None, None).value.unwrap().converged);
}

/// 중간 순번은 board 파일을 보존하고 표시 줄을 붙이며 다른 두 자산을 닫는다. 다시 실행도 수렴이고 조회의 돌려받지 않음 목록에
/// 오르지 않는다(Python `test_middle_ordinal_keeps_the_board_round_and_closes_the_other_two`, `test_middle_ordinal_abandon_is_idempotent_too`,
/// `test_middle_ordinal_abandon_is_not_listed_as_unharvested`, `test_max_ordinal_abandon_leaves_no_gap_for_the_remaining_rounds`).
#[test]
fn abandon_of_a_middle_ordinal_keeps_the_board_round() {
    let flow = Flow::pool("middle");
    let architect = flow.prepare("T-0001", "architect").value.unwrap();
    flow.fill(&architect.path, "\n설계.\n");
    let first = architect.clone();
    // 같은 티켓에 순번 2 를 손으로 둬 순번 1 이 중간이 되게 한다.
    std::fs::write(flow.rounds_dir("T-0001").join("02-developer.md"), "## 구현 보충 (developer · 2026-01-01)\n\n산출\n").unwrap();
    std::fs::write(&first.path, flow.board_round("T-0001", "01-architect.md").unwrap()).unwrap();
    let result = flow.abandon(&first.path, true, None, None).value.unwrap();
    assert!(result.converged && !result.board_removed && result.run_dir_removed, "{result:?}");
    assert!(flow.board_round("T-0001", "01-architect.md").unwrap().contains("pm-review-refused"));
    assert!(flow.abandon(&first.path, true, None, None).value.unwrap().converged);
    let listed = flow.call(None, |ctx| ticket_copy_records(&flow.home, ctx.out, None, true).unwrap()).value;
    assert!(listed.is_empty());
}

/// 다시 준비로 같은 순번을 쓴 새 run 은 옛 run 돌려받기가 덮어쓰지 못한다(Python `test_reused_ordinal_survives_the_old_runs_collect`,
/// `test_abandon_leaves_other_live_runs_untouched`, `test_abandon_refuses_an_unprepared_path`).
#[test]
fn abandon_and_reprepare_keep_runs_apart() {
    let flow = Flow::pool("reuse");
    let old = flow.prepare("T-0001", "architect").value.unwrap();
    let other = flow.prepare("T-0002", "architect").value.unwrap();
    flow.abandon(&old.path, true, None, None).value.unwrap();
    assert!(other.path.exists());
    let new = flow.prepare("T-0001", "architect").value.unwrap();
    assert_eq!(new.ordinal, 1);
    assert_eq!(refusal(flow.collect(&old.path).value), format!("이미 포기된 준비는 돌려받을 수 없습니다: {}", old.path.display()));
    let stranger = flow.tree.join("y.md");
    std::fs::write(&stranger, "y").unwrap();
    assert!(refusal(flow.abandon(&stranger, true, None, None).value).starts_with("위임 라운드 기록에 준비 기록 없음: "));
}

// ── 조회 ────────────────────────────────────────────────────────────────

/// 조회는 사본마다 마지막 행을 준비 시각 내림차순으로 보이고 `--uncollected` 는 돌려받지도 놓지도 않은 행만 보인다(M11).
#[test]
fn copies_lists_the_latest_row_per_copy() {
    let flow = Flow::pool("copies");
    let collected = flow.architect_done("T-0001");
    let abandoned = flow.prepare("T-0002", "architect").value.unwrap();
    flow.abandon(&abandoned.path, true, None, None).value.unwrap();
    let pending = flow.prepare("T-0002", "architect").value.unwrap();
    let all = flow.call(None, |ctx| ticket_copy_records(&flow.home, ctx.out, None, false).unwrap()).value;
    // 사본(run_id 가 다른 경로)마다 마지막 행 하나 — 돌려받음, 놓음, 돌려받지 않음.
    assert_eq!(all.len(), 3);
    assert_eq!(row_text(&all[0], "copy"), pending.path.display().to_string());
    let uncollected = flow.call(None, |ctx| ticket_copy_records(&flow.home, ctx.out, None, true).unwrap()).value;
    assert_eq!(uncollected.len(), 1);
    assert_eq!(row_text(&uncollected[0], "copy"), pending.path.display().to_string());
    let one = flow.call(None, |ctx| ticket_copy_records(&flow.home, ctx.out, Some("T-0001"), false).unwrap()).value;
    assert_eq!(row_text(&one[0], "copy"), collected.path.display().to_string());
}

// ── 슬롯 `.git` 없음(D1) ─────────────────────────────────────────────────

/// `.git` 없는 대여 슬롯을 `--cwd` 로 준 준비는 첫 부작용 앞에서 엔진 오류로 끝나고 슬롯을 작업 폴더로 띄운 git 이 0회다. PM 홈·board·
/// 기록·사본 목록이 그대로다(Python 은 PM 홈 `.local` 에 사본을 깔고 board 를 예약·커밋했다).
#[test]
fn slot_without_git_prepare_is_an_engine_error_with_no_git_and_no_write() {
    let flow = Flow::pool("nogit-prepare");
    std::fs::remove_file(flow.tree.join(".git")).unwrap();
    let before = flow.state();
    let home_local: Vec<_> = std::fs::read_dir(flow.home.join(".project_manager/.local")).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    let real = RealGit::new(&flow.env).unwrap();
    let counting = Counting { inner: real, slot: flow.tree.clone(), calls: RefCell::new(0) };
    let called = flow.call(Some(&counting), |ctx| {
        let cwd = CopyCwd::resolve(ctx, &flow.tree)?;
        prepare_ticket_copy(ctx, "T-0001", &PrepareRequest { role: "architect", cwd: &cwd, owner_pid: None, reopen_ordinal: None })
    });
    match called.value.unwrap_err() {
        CopyError::Pm(pm_core::exit::PmError::Engine(error)) => {
            assert_eq!(error.kind, "RuntimeError");
            assert!(error.detail.starts_with("슬롯 'work/code_1' 의 폴더 ") && error.detail.contains("`.git` 이 없다"), "{}", error.detail);
        }
        other => panic!("엔진 오류가 아니다: {other}"),
    }
    assert_eq!(*counting.calls.borrow(), 0);
    assert_eq!(flow.state(), before);
    let after: Vec<_> = std::fs::read_dir(flow.home.join(".project_manager/.local")).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(after, home_local);
    assert!(!flow.home.join(".project_manager/.local/delegate-ticket-copies").exists());
}

/// `.git` 이 있을 때 준비한 사본을 `.git` 을 치운 뒤 돌려받거나 놓으면 같은 엔진 오류이고 git 0회, 상태 그대로다.
#[test]
fn slot_without_git_collect_and_abandon_are_engine_errors() {
    let flow = Flow::pool("nogit-collect");
    let plan = flow.prepare("T-0001", "architect").value.unwrap();
    flow.fill(&plan.path, "\n설계.\n");
    let pointer = std::fs::read(flow.tree.join(".git")).unwrap();
    std::fs::remove_file(flow.tree.join(".git")).unwrap();
    let before = flow.state();
    for abandon in [false, true] {
        let counting = Counting { inner: RealGit::new(&flow.env).unwrap(), slot: flow.tree.clone(), calls: RefCell::new(0) };
        let called = flow.call(Some(&counting), |ctx| {
            let cwd = CopyCwd::resolve(ctx, &flow.tree)?;
            if abandon {
                abandon_ticket_copy(ctx, &AbandonRequest { copy: &plan.path, cwd: &cwd, assume_dead: true, superseded_by: None, discard_reason: None }).map(|_| ())
            } else {
                collect_ticket_copy(ctx, &plan.path, &cwd).map(|_| ())
            }
        });
        assert!(matches!(called.value, Err(CopyError::Pm(_))), "{:?}", called.value.err().map(|error| error.to_string()));
        assert_eq!(*counting.calls.borrow(), 0);
        assert_eq!(flow.state(), before);
    }
    std::fs::write(flow.tree.join(".git"), pointer).unwrap();
    assert!(flow.collect(&plan.path).value.unwrap().changed);
}

// ── 리뷰 준비의 developer 산출 판정·설계 근거·다시 연 developer ───────────────

/// 리뷰 준비는 최신 developer 라운드가 빈 양식이면 경고하고, 돌려받았으면 조용하다. developer 준비 자체는 판정하지 않는다(Python
/// `test_review_prepare_over_a_seed_developer_round_is_loud`, `test_review_prepare_over_a_seed_first_developer_round_is_loud`,
/// `test_review_prepare_over_a_collected_developer_round_is_silent`, `test_developer_round_preparation_is_never_judged`,
/// `test_seed_judgment_consumes_the_collect_seed_comparison`, `test_seed_judgment_reads_the_round_pending_flag`).
#[test]
fn prepare_review_over_a_seed_developer_round_is_loud() {
    let warning = "경고: 리뷰 라운드를 산출 없는 developer 라운드 위에서 준비합니다 — 02-developer.md 이 빈 양식 그대로입니다.";
    let flow = Flow::pool("review-seed");
    flow.architect_done("T-0001");
    let developer = flow.prepare("T-0001", "developer");
    assert!(!developer.err.contains("산출 없는 developer 라운드"), "{}", developer.err);
    let loud = flow.prepare("T-0001", "code-reviewer");
    assert!(loud.err.contains(warning), "{}", loud.err);
    loud.value.unwrap();
    let flow = Flow::pool("review-collected");
    flow.architect_done("T-0001");
    let plan = flow.prepare("T-0001", "developer").value.unwrap();
    flow.fill(&plan.path, "\n구현 보고.\n");
    flow.collect(&plan.path).value.unwrap();
    let silent = flow.prepare("T-0001", "code-reviewer");
    assert!(!silent.err.contains("산출 없는 developer 라운드"), "{}", silent.err);
    assert!(silent.value.unwrap().path.parent().unwrap().join("rounds/02-developer.md").is_file());
}

/// developer 준비의 설계 근거 — 머리말 `design: done` 이 없고 architect 라운드가 빈 양식뿐이면 거절, 돌려받은 뒤 통과. architect 준비는
/// 설계 근거를 보지 않는다(Python `test_design_check_rejects_a_seed_only_architect_round_then_passes_after_collect`,
/// `test_design_check_passes_after_a_collected_architect_round`, `test_design_check_does_not_apply_to_non_developer_roles`,
/// `test_design_check_rejects_when_no_evidence_is_on_record`).
#[test]
fn prepare_developer_needs_design_evidence() {
    let flow = Flow::pool("design");
    let spec = flow.board.join("tickets/open/T-0001-t.md");
    std::fs::write(&spec, spec_text("T-0001", "open").replace("design: done\n", "")).unwrap();
    let architect = flow.prepare("T-0001", "architect").value.unwrap();
    let before = flow.state();
    let refused = refusal(flow.prepare("T-0001", "developer").value);
    assert!(refused.starts_with("developer 라운드 준비 거부 — "), "{refused}");
    assert_eq!(flow.state(), before);
    flow.fill(&architect.path, "\n설계 산출.\n");
    flow.collect(&architect.path).value.unwrap();
    assert_eq!(flow.prepare("T-0001", "developer").value.unwrap().ordinal, 2);
}

/// 다시 연 developer 라운드는 같은 파일로 돌려받고 슬롯 커밋을 만든다(Python `test_a_reopened_developer_round_collects_into_the_same_file`).
#[test]
fn collect_reopened_developer_round_into_the_same_file() {
    let flow = Flow::pool("reopen-dev");
    flow.architect_done("T-0001");
    let first = flow.prepare("T-0001", "developer").value.unwrap();
    flow.fill(&first.path, "\n첫 보고.\n");
    flow.collect(&first.path).value.unwrap();
    let reopened = flow.prepare_with("T-0001", "developer", Some(2)).value.unwrap();
    assert_eq!(reopened.ordinal, 2);
    assert!(std::fs::read_to_string(&reopened.path).unwrap().contains("첫 보고."));
    flow.fill(&reopened.path, "\n둘째 보고.\n");
    std::fs::write(flow.tree.join("x.py"), "x = 9\n").unwrap();
    assert!(flow.collect(&reopened.path).value.unwrap().changed);
    let board = flow.board_round("T-0001", "02-developer.md").unwrap();
    assert!(board.contains("첫 보고.") && board.contains("둘째 보고."), "{board}");
    assert_eq!(flow.round_names("T-0001"), vec!["01-architect.md".to_string(), "02-developer.md".to_string()]);
    assert_eq!(flow.git(&flow.tree, &["log", "-1", "--format=%s"]).trim(), "제목 T-0001");
}

/// 기록 행의 `copy` 가 다른 자리를 가리키거나 값이 깨졌으면 그 사본을 인가하지 않는다(Python
/// `test_collect_refuses_a_row_pointing_outside_or_above_the_run_dir`, `test_collect_refuses_when_the_authorising_row_is_value_corrupt`).
#[test]
fn collect_refuses_a_row_that_does_not_authorize_the_path() {
    let flow = Flow::pool("row");
    let plan = flow.prepare("T-0001", "architect").value.unwrap();
    flow.fill(&plan.path, "\n설계.\n");
    let seed = flow.board_round("T-0001", "01-architect.md").unwrap();
    let original = std::fs::read_to_string(flow.record_file()).unwrap();
    let shown = pm_pycompat::pyjson::dumps_str(&plan.path.display().to_string());
    let outside = pm_pycompat::pyjson::dumps_str(&flow.tree.join("elsewhere/01-architect.md").display().to_string());
    std::fs::write(flow.record_file(), original.replace(&shown, &outside)).unwrap();
    let before = flow.state();
    assert!(refusal(flow.collect(&plan.path).value).starts_with("위임 라운드 기록에 준비 기록 없음: "));
    assert_eq!(flow.state(), before);
    std::fs::write(flow.record_file(), original.replace("\"ordinal\":1", "\"ordinal\":\"1\"")).unwrap();
    let corrupt = flow.collect(&plan.path);
    assert!(matches!(corrupt.value, Err(CopyError::Delegate(_))), "{:?}", corrupt.value.as_ref().err().map(ToString::to_string));
    assert_eq!(flow.board_round("T-0001", "01-architect.md").unwrap(), seed);
    std::fs::write(flow.record_file(), original).unwrap();
    assert!(flow.collect(&plan.path).value.unwrap().changed);
}

// ── 남은 대응: board 동기, 설계 근거, 리뷰 빈 양식, 명령 검증, 놓기 ──────────────────

/// 사본 산출을 그 역할이 실제로 돌려받을 수 있는 꼴로 바꿔 쓴다(Python `_write_round_output` 과 같은 자리).
fn write_output(path: &Path, role: &str) {
    let text = std::fs::read_to_string(path).unwrap();
    if role == "code-reviewer" {
        let header = text.split('\n').next().unwrap().to_string();
        let payload = format!("{{\"version\":{},\"findings\":[],\"confirmations\":[]}}", pm_core::review::PM_REVIEW_VERSION);
        std::fs::write(path, format!("{header}\n\n## must-fix\n- 없음\n\n## 판정\n판정: 통과 · finding 0건\n\n```{}\n{payload}\n```\n", pm_core::review::PM_REVIEW_BLOCK)).unwrap();
        return;
    }
    let filled = format!("{text}\n## 산출\n- {role} 실측\n").replace("- 결과: <rc=0 · 실행 결과 요약>", "- 결과: rc=0 · fixture green");
    std::fs::write(path, filled).unwrap();
}

/// 지정한 ID 를 수정 계약과 함께 실은 리뷰 산출(Python `_write_review_output`).
fn write_review_output(path: &Path, ids: &[&str], ticket: &str, command: &str, expected: &str) {
    let header = std::fs::read_to_string(path).unwrap().split('\n').next().unwrap().to_string();
    let findings: Vec<String> = ids
        .iter()
        .map(|id| {
            format!(
                "{{\"id\":\"{id}\",\"class\":\"implementation-defect\",\"severity\":\"must-fix\",\"authority\":\"[[{ticket}]] §완료 조건\",\"evidence\":\"{id} 실측\",\"recommendation\":\"현재 fix에서 계약대로 수정\",\"fix_contract\":{{\"location\":\"src/example.py:1\",\"failure\":\"{id} red\",\"design\":\"현재 fix 경계 안에서 결함을 제거\",\"test\":\"tests/test_review_regression.py 회귀를 추가\",\"command\":{},\"expected\":{}}},\"design_change\":false}}",
                pm_pycompat::pyjson::dumps_str(command),
                pm_pycompat::pyjson::dumps_str(expected)
            )
        })
        .collect();
    let must: String = ids.iter().map(|id| format!("- {id}\n")).collect();
    let payload = format!("{{\"version\":{},\"findings\":[{}],\"confirmations\":[]}}", pm_core::review::PM_REVIEW_VERSION, findings.join(","));
    std::fs::write(path, format!("{header}\n\n## must-fix\n{must}\n## 판정\n판정: 반려\n\n```{}\n{payload}\n```\n", pm_core::review::PM_REVIEW_BLOCK)).unwrap();
}

/// PM 판정 블록을 명세에 덧붙인다 — 지적 0건 수용 또는 지적 하나 수락(Python `_record_finding_zero`, `_record_accepted_finding`).
fn record_disposition(flow: &Flow, ticket: &str, ordinal: u64, accepted: Option<&str>) {
    let body = match accepted {
        None => "\"finding_zero\":\"accepted\"".to_string(),
        Some(id) => format!("\"dispositions\":[{{\"id\":\"{id}\",\"decision\":\"accepted\",\"reason\":\"fix에서 해소\",\"scope\":\"{id} 계약 범위\",\"prerequisite\":\"\"}}]"),
    };
    let payload = format!(
        "{{\"version\":{},\"reviewer_role\":\"code-reviewer\",\"reviewer_ordinal\":{ordinal},{body}}}",
        pm_core::review::PM_REVIEW_DISPOSITION_VERSION
    );
    let spec = flow.board.join("tickets/open").join(format!("{ticket}-t.md"));
    let mut text = std::fs::read_to_string(&spec).unwrap();
    text.push_str(&format!("\n```{}\n{payload}\n```\n", pm_core::review::PM_REVIEW_DISPOSITION_BLOCK));
    std::fs::write(&spec, text).unwrap();
}

/// 한 단계를 준비해 산출을 쓰고 돌려받는다. 리뷰 단계는 지적 0건 수용까지 적는다(Python `_advance`).
fn advance(flow: &Flow, ticket: &str, role: &str) -> TicketCopyPlan {
    let plan = flow.prepare(ticket, role).value.unwrap();
    write_output(&plan.path, role);
    let called = flow.collect(&plan.path);
    assert!(called.value.as_ref().is_ok_and(|result| result.changed), "{role}: {:?} {}", called.value.as_ref().err().map(ToString::to_string), called.err);
    if role == "code-reviewer" {
        record_disposition(flow, ticket, plan.ordinal, None);
    }
    plan
}

/// architect 사본의 계약 빈 양식을 주어진 계약 행으로 바꾼다.
#[cfg(unix)]
fn put_contract(path: &Path, rows: &[(&str, &str, &str, &str)]) {
    let seed = std::fs::read_to_string(path).unwrap();
    let tests: Vec<String> = rows
        .iter()
        .map(|(id, target, command, expected)| {
            format!(
                "{{\"id\":\"{id}\",\"target\":{},\"command\":{},\"expected\":{},\"negative\":\"계약 누락을 거부\"}}",
                pm_pycompat::pyjson::dumps_str(target),
                pm_pycompat::pyjson::dumps_str(command),
                pm_pycompat::pyjson::dumps_str(expected)
            )
        })
        .collect();
    let contract = format!("```pm-architect-tests-v1\n{{\"version\":1,\"tests\":[{}]}}\n```\n", tests.join(","));
    let start = seed.find("```pm-architect-tests-v1").unwrap();
    let end = seed[start + 3..].find("```\n").unwrap() + start + 3 + 4;
    std::fs::write(path, format!("{}{contract}{}", &seed[..start], &seed[end..])).unwrap();
}

/// 명령 검증 구성 — 슬롯 값(대여 기록)과 저장소 값(areas.md), 늘 초록인 계약 명령, 계약을 실어 돌려받은 architect 와 준비한
/// developer 사본.
#[cfg(unix)]
fn command_developer(tag: &str, slot_value: &str, repo_value: Option<&str>, extra: &[(&str, &str, &str, &str)]) -> (Flow, TicketCopyPlan) {
    let flow = Flow::pool(tag);
    let probe = flow.tmp.join("probe.sh");
    fake_exec::write_executable(&probe, "#!/bin/sh\necho 'test result: ok. 2 passed'\n");
    flow.set_verify(Some(slot_value));
    if let Some(repo) = repo_value {
        std::fs::write(flow.board.join("areas.md"), format!("{AREAS_HEADER}| code | code | | {repo} | | main | | |\n")).unwrap();
    }
    let architect = flow.prepare("T-0001", "architect").value.unwrap();
    let probe_text = probe.display().to_string();
    let mut rows = vec![("AT-001", "tests/test_x.py", probe_text.as_str(), "1 passed")];
    rows.extend_from_slice(extra);
    put_contract(&architect.path, &rows);
    let collected = flow.collect(&architect.path);
    assert!(collected.value.is_ok(), "{:?}", collected.value.err().map(|error| error.to_string()));
    let developer = flow.prepare("T-0001", "developer").value.unwrap();
    (flow, developer)
}

fn walk_files(root: &Path, name: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else if path.file_name().is_some_and(|item| item == name) {
                found.push(path);
            }
        }
    }
    found
}

/// board 원격 bare 를 붙이고 지금 상태를 올린다.
#[cfg(unix)]
fn board_remote(flow: &Flow) -> PathBuf {
    let remote = flow.tmp.join("board-remote.git");
    flow.git(&flow.tmp, &["init", "-q", "--bare", remote.to_str().unwrap()]);
    flow.git(&flow.board, &["remote", "add", "origin", remote.to_str().unwrap()]);
    flow.git(&flow.board, &["push", "-q", "-u", "origin", "main"]);
    remote
}

/// 준비의 board 동기는 사용자 변경(색인·작업 트리·추적 안 된 파일)을 건드리지 않고 라운드 파일만 커밋하며, 로컬 기록과 원격 공유를
/// 구분해 말한다. 커밋 실패는 기록 보류, 원격 실패(받기·올리기)는 동기 보류다(Python
/// `test_t0928_prepare_sync_preserves_scope_and_reports_local_vs_remote`(8). 받기·올리기 호출 차례 단언은 실제 원격으로 바꿨다).
#[cfg(unix)]
#[test]
fn prepare_board_sync_keeps_user_changes_and_reports_local_and_remote() {
    for mode in ["success", "commit", "offline", "push"] {
        for dirty in [false, true] {
            let flow = Flow::pool("sync");
            std::fs::write(flow.board.join("user.unstaged"), "원본\n").unwrap();
            std::fs::write(flow.board.join("user.staged"), "원본\n").unwrap();
            flow.git(&flow.board, &["add", "user.unstaged", "user.staged"]);
            flow.git(&flow.board, &["commit", "-qm", "user files"]);
            let remote = board_remote(&flow);
            let names: &[&str] = if dirty { &["user.staged", "user.unstaged", "user.untracked"] } else { &["user.untracked"] };
            for name in names {
                std::fs::write(flow.board.join(name), "사용자 변경\n").unwrap();
            }
            if dirty {
                flow.git(&flow.board, &["add", "user.staged"]);
            }
            let index_before = flow.git(&flow.board, &["show", ":user.staged"]);
            let head = flow.git(&flow.board, &["rev-parse", "HEAD"]);
            match mode {
                "commit" => std::fs::write(flow.board.join(".git/index.lock"), "").unwrap(),
                "offline" => {
                    flow.git(&flow.board, &["remote", "set-url", "origin", flow.tmp.join("missing.git").to_str().unwrap()]);
                }
                "push" => fake_exec::write_executable(&remote.join("hooks/pre-receive"), "#!/bin/sh\nexit 1\n"),
                _ => {}
            }
            let called = flow.prepare("T-0001", "architect");
            let plan = called.value.unwrap();
            let _ = std::fs::remove_file(flow.board.join(".git/index.lock"));
            assert!(plan.path.is_file() && plan.board_path.is_file());
            let diagnostic = format!("{}{}", called.out, called.err);
            let case = format!("{mode} dirty={dirty}");
            if mode == "commit" {
                assert_eq!(flow.git(&flow.board, &["rev-parse", "HEAD"]), head, "{case}");
                assert!(diagnostic.contains("기록 보류") && !diagnostic.contains("로컬 기록 완료"), "{case}: {diagnostic}");
            } else {
                assert_ne!(flow.git(&flow.board, &["rev-parse", "HEAD"]), head, "{case}");
                let committed = flow.git(&flow.board, &["show", "--format=", "--name-only", "HEAD"]);
                assert!(committed.lines().any(|name| name == "tickets/rounds/T-0001/01-architect.md"), "{case}: {committed}");
                assert!(!committed.contains("user."), "{case}: {committed}");
                assert!(diagnostic.contains("로컬 기록 완료") && !diagnostic.contains("원격 공유 완료"), "{case}: {diagnostic}");
                if mode == "success" {
                    let remote_head = flow.git(&remote, &["rev-parse", "main"]);
                    assert_eq!(remote_head, flow.git(&flow.board, &["rev-parse", "HEAD"]), "{case}");
                } else {
                    assert!(called.err.contains("sync 보류"), "{case}: {}", called.err);
                }
            }
            assert_eq!(flow.git(&flow.board, &["show", ":user.staged"]), index_before, "{case}");
            let staged = flow.git(&flow.board, &["diff", "--cached", "--name-only"]);
            assert_eq!(staged.lines().collect::<Vec<_>>(), if dirty { vec!["user.staged"] } else { Vec::new() }, "{case}");
            assert_eq!(std::fs::read_to_string(flow.board.join("user.unstaged")).unwrap(), if dirty { "사용자 변경\n" } else { "원본\n" }, "{case}");
            assert_eq!(flow.git(&flow.board, &["ls-files", "user.untracked"]), "", "{case}");
        }
    }
}

/// 별도 board git 이 없는 홈은 동기 없이 그 사실을 말한다(Python `test_t0928_prepare_sync_legacy_keeps_noop_semantics`).
#[test]
fn prepare_without_a_board_git_says_so() {
    let flow = Flow::pool("legacy");
    std::fs::remove_dir_all(flow.board.join(".git")).unwrap();
    let called = flow.prepare("T-0001", "architect");
    assert!(called.value.unwrap().path.is_file());
    let diagnostic = format!("{}{}", called.out, called.err);
    assert!(diagnostic.contains("별도 board-git 없음") && !diagnostic.contains("로컬 기록 완료"), "{diagnostic}");
}

/// 명세 `touches` 가 깨져도 준비는 명세 바이트를 그대로 두고, 대시보드에 형식 오류를 적고, 라운드를 커밋한다(Python
/// `test_t0928_prepare_sync_marks_malformed_touches_and_preserves_source`(6)).
#[test]
fn prepare_marks_malformed_touches_and_keeps_the_spec() {
    for malformed in ["{broken: true}", "{}", "broken", "0", "''", "[ok.py, {}]"] {
        let flow = Flow::pool("touches");
        let spec = flow.board.join("tickets/open/T-0001-t.md");
        let text = spec_text("T-0001", "open").replace("cluster: C-gen\n", &format!("cluster: C-gen\ntouches: {malformed}\n"));
        std::fs::write(&spec, &text).unwrap();
        flow.git(&flow.board, &["commit", "-qam", "touches"]);
        let head = flow.git(&flow.board, &["rev-parse", "HEAD"]);
        let plan = flow.prepare("T-0001", "architect").value.unwrap();
        let dashboards = walk_files(&flow.home.join(".project_manager"), "board.md");
        assert!(dashboards.iter().any(|path| std::fs::read_to_string(path).unwrap().contains("touches 형식 오류")), "{malformed}: {dashboards:?}");
        assert_eq!(std::fs::read_to_string(&spec).unwrap(), text, "{malformed}");
        assert_eq!(std::fs::read_to_string(plan.path.with_file_name("spec.md")).unwrap(), text, "{malformed}");
        assert_eq!(flow.records().len(), 1);
        assert_ne!(flow.git(&flow.board, &["rev-parse", "HEAD"]), head);
        let committed = flow.git(&flow.board, &["show", "--format=", "--name-only", "HEAD"]);
        assert!(committed.lines().any(|name| name == "tickets/rounds/T-0001/01-architect.md"), "{committed}");
    }
}

/// run-dir 돌려받기는 기록 행이 인가한 자리만 돌려받는다 — 끼워 넣은 자리는 무시하고, 그 경로를 직접 주면 거절이다(Python
/// `test_run_dir_collect_refuses_a_seat_the_record_does_not_authorize`).
#[test]
fn collect_cluster_ignores_a_smuggled_seat() {
    let flow = Flow::pool("smuggle");
    let members = ["T-0001".to_string()];
    let plan = flow
        .call(None, |ctx| {
            let cwd = CopyCwd::resolve(ctx, &flow.tree)?;
            prepare_cluster_copy(ctx, "C-gen", Some(&members), &PrepareRequest { role: "architect", cwd: &cwd, owner_pid: None, reopen_ordinal: None })
        })
        .value
        .unwrap();
    let smuggled = plan.run_dir.join("T-9999/01-architect.md");
    std::fs::create_dir_all(smuggled.parent().unwrap()).unwrap();
    std::fs::write(&smuggled, "## 설계\n밀반입\n").unwrap();
    flow.fill(&plan.rounds[0].path, "\n## 경계 실측\n- 실측\n");
    let outcomes = flow.call(None, |ctx| collect_cluster_copy(ctx, &plan.run_dir, &CopyCwd::resolve(ctx, &flow.tree)?)).value.unwrap();
    assert_eq!(outcomes.iter().map(|item| item.ticket.as_str()).collect::<Vec<_>>(), ["T-0001"]);
    assert!(!flow.rounds_dir("T-9999").exists());
    assert!(refusal(flow.collect(&smuggled).value).starts_with("위임 라운드 기록에 준비 기록 없음: "));
}

/// developer 준비의 설계 근거 표 — 근거 ②(`design: done` 과 채운 설계 절)는 architect 빈 양식만 있어도 통과, 묶음 architect 라운드를
/// 돌려받으면 멤버마다 근거, 폐지한 면제 값은 architect 를 돌려받았어도 인식 불가 거절, 머리말을 읽지 못하면 묶음 해소에서 읽기
/// 오류(D3)다(Python `test_cluster_architect_round_satisfies_the_per_ticket_design_check`, `test_design_check_passes_with_done_and_a_filled_design_section`,
/// `test_design_check_rejects_the_abolished_exemption_value`, `test_design_check_rejects_the_abolished_exemption_value_in_both_shapes`,
/// `test_design_check_rejects_unparseable_design_scalar_without_crashing`, `test_design_check_rejects_malformed_frontmatter_even_with_a_collected_architect_round`,
/// `test_design_check_rejects_invalid_design_even_with_a_collected_architect_round`).
#[test]
fn prepare_developer_design_evidence_table() {
    // 근거 ②: 이 홈의 명세가 그 꼴이다.
    let flow = Flow::pool("design-done");
    flow.prepare("T-0001", "architect").value.unwrap();
    assert_eq!(flow.prepare("T-0001", "developer").value.unwrap().board_path.file_name().unwrap(), "02-developer.md");

    // 묶음 architect 라운드가 멤버마다 근거가 된다.
    let flow = Flow::pool("design-cluster");
    for ticket in ["T-0001", "T-0002"] {
        let spec = flow.board.join("tickets/open").join(format!("{ticket}-t.md"));
        std::fs::write(&spec, spec_text(ticket, "open").replace("design: done", "design: n/a")).unwrap();
        assert!(refusal(flow.prepare(ticket, "developer").value).contains("다음 라운드는 architect 인데 developer 을 요청했습니다"));
    }
    let members = ["T-0001".to_string(), "T-0002".to_string()];
    let plan = flow
        .call(None, |ctx| {
            let cwd = CopyCwd::resolve(ctx, &flow.tree)?;
            prepare_cluster_copy(ctx, "C-gen", Some(&members), &PrepareRequest { role: "architect", cwd: &cwd, owner_pid: None, reopen_ordinal: None })
        })
        .value
        .unwrap();
    assert!(refusal(flow.prepare("T-0001", "developer").value).starts_with("developer 라운드 준비 거부 — "));
    for round in &plan.rounds {
        flow.fill(&round.path, &format!("\n## 경계 실측\n- {} 실측\n", round.ticket));
    }
    flow.call(None, |ctx| collect_cluster_copy(ctx, &plan.run_dir, &CopyCwd::resolve(ctx, &flow.tree)?)).value.unwrap();
    for ticket in ["T-0001", "T-0002"] {
        assert_eq!(flow.prepare(ticket, "developer").value.unwrap().board_path.file_name().unwrap(), "02-developer.md");
    }

    // 폐지한 면제 값과 읽지 못하는 머리말 — architect 를 돌려받기 전·후 모두.
    let cases = [
        ("design: 'waived: 검증 스코프 밖'", "design 값 인식 불가"),
        ("design: waived", "design 값 인식 불가"),
        ("design: 'waived: 리뷰 상한 초과'", "design 값 인식 불가"),
        ("design: waived: 인용 없는 콜론 스칼라", "PM 홈 티켓 머리말 읽기 실패: "),
    ];
    for (line, expected) in cases {
        for collected in [false, true] {
            let flow = Flow::pool("design-bad");
            let architect = flow.prepare("T-0001", "architect").value.unwrap();
            if collected {
                flow.fill(&architect.path, "\n설계.\n");
                flow.collect(&architect.path).value.unwrap();
            }
            let spec = flow.board.join("tickets/open/T-0001-t.md");
            std::fs::write(&spec, spec_text("T-0001", "open").replace("design: done", line)).unwrap();
            let rows = flow.records().len();
            let error = refusal(flow.prepare("T-0001", "developer").value);
            assert!(error.contains(expected), "{line} collected={collected}: {error}");
            assert_eq!(flow.records().len(), rows);
            assert_eq!(flow.round_names("T-0001"), ["01-architect.md"]);
        }
    }
}

/// 리뷰 빈 양식 — 같은 역할의 앞 라운드가 없으면 확인 자리표시 `F-NNN`, 다른 역할 라운드 산문의 ID 는 다음 번호를 밀어 올리고 그
/// 값이 빈 양식·계획에 든다. 지적 ID 가 하나도 없으면 첫 번호이고 리뷰가 아닌 역할의 계획 값은 빈 글이다(Python
/// `test_review_seed_prefill_ignores_other_role_rounds`, `test_review_seed_and_preamble_hold_the_next_finding_id_after_a_prose_citation`,
/// `test_a_ticket_without_any_finding_id_seeds_the_first_number`. 안내문 단언은 R4-09).
#[test]
fn prepare_review_seed_holds_the_next_finding_id() {
    let compact = |path: &Path| std::fs::read_to_string(path).unwrap().replace(' ', "");
    let flow = Flow::pool("review-prefill");
    advance(&flow, "T-0001", "architect");
    let developer = flow.prepare("T-0001", "developer").value.unwrap();
    assert_eq!(developer.next_finding_id, "");
    flow.fill(&developer.path, "\nF-042 를 산문으로 언급\n");
    flow.collect(&developer.path).value.unwrap();
    let reviewer = flow.prepare("T-0001", "code-reviewer").value.unwrap();
    let block = compact(&reviewer.path);
    let block = block.split("```pm-review-v1").nth(1).unwrap();
    assert!(block.contains("\"confirmations\":[{\"id\":\"F-NNN\""), "{block}");

    let flow = Flow::pool("review-cite");
    let architect = flow.prepare("T-0001", "architect").value.unwrap();
    flow.fill(&architect.path, "\n앞선 논의의 F-003 을 이어 본다\n");
    flow.collect(&architect.path).value.unwrap();
    advance(&flow, "T-0001", "developer");
    let reviewer = flow.prepare("T-0001", "code-reviewer").value.unwrap();
    let seed = std::fs::read_to_string(&reviewer.path).unwrap();
    assert!(seed.replace(' ', "").contains("\"id\":\"F-004\""), "{seed}");
    assert!(seed.split("## 판정").next().unwrap().contains("`F-004` 부터"), "{seed}");
    assert_eq!(reviewer.next_finding_id, "F-004");
    assert_eq!(std::fs::read_to_string(&reviewer.board_path).unwrap(), seed);

    let flow = Flow::pool("review-first");
    advance(&flow, "T-0001", "architect");
    advance(&flow, "T-0001", "developer");
    let reviewer = flow.prepare("T-0001", "code-reviewer").value.unwrap();
    assert_eq!(reviewer.next_finding_id, "F-001");
    assert!(compact(&reviewer.path).contains("\"id\":\"F-001\""));
}

/// 리뷰 준비 판정 — developer 없는 리뷰는 순서 거절이고 경고가 없다. CRLF 로 바뀐 빈 양식도 빈 양식이다(Python
/// `test_review_prepare_without_any_developer_round_is_silent`, `test_crlf_seed_round_is_still_judged_as_seed`).
#[test]
fn prepare_review_judges_the_developer_seed() {
    let flow = Flow::pool("review-order");
    let called = flow.prepare("T-0001", "code-reviewer");
    assert!(refusal(called.value).contains("다음 라운드는 architect"));
    assert!(!called.err.contains("산출 없는 developer 라운드"));
    let flow = Flow::pool("review-crlf");
    advance(&flow, "T-0001", "architect");
    let developer = flow.prepare("T-0001", "developer").value.unwrap();
    let seed = std::fs::read_to_string(&developer.board_path).unwrap();
    std::fs::write(&developer.board_path, seed.replace('\n', "\r\n")).unwrap();
    let called = flow.prepare("T-0001", "code-reviewer");
    assert!(called.err.contains("경고: 리뷰 라운드를 산출 없는 developer 라운드 위에서 준비합니다"), "{}", called.err);
}

/// 판정 입력은 마지막 developer 라운드 하나다 — 마지막이 산출이면 조용하고, 마지막이 빈 양식이면 앞선 산출 라운드 이름을 값으로
/// 말한다(Python `test_only_the_latest_developer_round_is_the_judgment_input`).
#[test]
fn review_judgment_reads_only_the_latest_developer_round() {
    let warning = |flow: &Flow| {
        let Ok(rounds) = pm_infra::stores::load_rounds(&flow.board.join("tickets"), "T-0001") else { panic!("라운드 읽기 실패") };
        pm_core::round_form::uncollected_developer_round_warning(&rounds).unwrap()
    };
    let flow = Flow::pool("latest-quiet");
    advance(&flow, "T-0001", "architect");
    flow.prepare("T-0001", "developer").value.unwrap();
    advance(&flow, "T-0001", "code-reviewer");
    advance(&flow, "T-0001", "developer");
    assert_eq!(warning(&flow), None);
    let flow = Flow::pool("latest-loud");
    advance(&flow, "T-0001", "architect");
    advance(&flow, "T-0001", "developer");
    advance(&flow, "T-0001", "code-reviewer");
    flow.prepare("T-0001", "developer").value.unwrap();
    let text = warning(&flow).unwrap();
    assert!(text.contains("04-developer.md") && text.contains("developer 산출 라운드: 02-developer.md"), "{text}");
    assert!(!text.contains("실리지 않습니다"));
}

/// 계약 없는 설계 뒤 developer 준비 — 명령 실행 검증만 예약 없이 거절하고, 없음·정하지 않음은 `## 회귀` 절 없이 준비한다(Python
/// `test_developer_prepare_requires_a_contract_only_for_command_verification`(6)).
#[test]
fn prepare_developer_needs_a_contract_only_for_command_verification() {
    for state in ["none", "unset", "command"] {
        for skeleton in [false, true] {
            let flow = Flow::pool("need-contract");
            let architect = flow.prepare("T-0001", "architect").value.unwrap();
            if !skeleton {
                let seed = std::fs::read_to_string(&architect.path).unwrap();
                let start = seed.find("```pm-architect-tests-v1").unwrap();
                let end = seed[start + 3..].find("```\n").unwrap() + start + 3 + 4;
                std::fs::write(&architect.path, format!("{}{}", &seed[..start], &seed[end..])).unwrap();
            }
            flow.fill(&architect.path, "\n설계 산출.\n");
            flow.collect(&architect.path).value.unwrap();
            match state {
                "none" => flow.set_verify(Some("none")),
                "unset" => flow.set_verify(None),
                _ => flow.set_verify(Some("command: ./ci.sh")),
            }
            let case = format!("{state} skeleton={skeleton}");
            let called = flow.prepare("T-0001", "developer");
            if state == "command" {
                let error = refusal(called.value);
                assert!(error.contains("계약"), "{case}: {error}");
                assert_eq!(flow.round_names("T-0001"), ["01-architect.md"], "{case}");
                assert!(flow.copies().is_empty(), "{case}");
                continue;
            }
            let plan = called.value.unwrap();
            assert_eq!(flow.round_names("T-0001"), ["01-architect.md", "02-developer.md"], "{case}");
            assert!(!std::fs::read_to_string(&plan.path).unwrap().contains("## 회귀"), "{case}");
        }
    }
}

/// 슬롯 값이 저장소 값보다 먼저다 — 빈 양식의 커맨드 줄과 계획 값이 슬롯 명령이고, 기록이 저장소 명령이면 적용 명령과 달라 거절이다
/// (Python `test_developer_form_and_collect_follow_the_slot_command_over_the_repo_command`, `test_developer_collect_refuses_a_record_of_the_repo_command`).
#[cfg(unix)]
#[test]
fn collect_developer_follows_the_slot_command_over_the_repo_command() {
    let (flow, plan) = command_developer("slot-over-repo", "command: ./slot-ci.sh", Some("command: ./repo-ci.sh"), &[]);
    let form = std::fs::read_to_string(&plan.path).unwrap();
    assert!(form.lines().any(|line| line == "- 커맨드: `./slot-ci.sh`"), "{form}");
    assert!(form.lines().any(|line| line == "- 결과: <rc=0 · 실행 결과 요약>"));
    assert!(format!("{:?}", plan.verification).contains("./slot-ci.sh"));
    write_output(&plan.path, "developer");
    let filled = std::fs::read_to_string(&plan.path).unwrap();
    std::fs::write(&plan.path, filled.replace("- 커맨드: `./slot-ci.sh`", "- 커맨드: `./repo-ci.sh`")).unwrap();
    let error = refusal(flow.collect(&plan.path).value);
    assert!(error.contains("적용 검증 명령과 다릅니다") && error.contains("기대='./slot-ci.sh'"), "{error}");
    std::fs::write(&plan.path, filled).unwrap();
    assert!(flow.collect(&plan.path).value.unwrap().changed);
}

/// 커맨드 줄은 적용 명령과 글자 그대로 대조할 뿐이다 — 리다이렉션이 든 명령도 결과 줄만 채우면 돌려받고, 옛 자리표시 커맨드는
/// 거절이다(Python `test_developer_collect_accepts_a_verify_command_with_shell_redirection`(2)).
#[cfg(unix)]
#[test]
fn collect_developer_accepts_a_verify_command_with_shell_redirection() {
    for command in ["./ci.sh < /dev/null 2>&1", "na-run tests"] {
        let (flow, plan) = command_developer("redirect", &format!("command: {command}"), None, &[]);
        assert!(std::fs::read_to_string(&plan.path).unwrap().lines().any(|line| line == format!("- 커맨드: `{command}`")));
        write_output(&plan.path, "developer");
        let filled = std::fs::read_to_string(&plan.path).unwrap();
        std::fs::write(&plan.path, filled.replace(&format!("- 커맨드: `{command}`"), "- 커맨드: `<실행 커맨드>`")).unwrap();
        assert!(refusal(flow.collect(&plan.path).value).contains("적용 검증 명령과 다릅니다"), "{command}");
        std::fs::write(&plan.path, filled).unwrap();
        assert!(flow.collect(&plan.path).value.unwrap().changed, "{command}");
    }
}

/// 잘못된 `## 회귀` 기록(절 없음, 다른 명령, rc 가 0 아님)은 전체 회귀를 다시 돌리지 않고 거절이다(Python
/// `test_developer_collect_rejects_invalid_record_without_running_full`(6). fix 단계는 같은 판정이고 끝 단계 거부는 PM 판단으로 없다).
#[cfg(unix)]
#[test]
fn collect_developer_refuses_an_invalid_record_without_running_full() {
    let cases = [
        ("missing", "## 회귀\n", "## 회귀 기록 누락\n", "절 정확히 1개"),
        ("mismatch", "- 커맨드: `FULL`", "- 커맨드: `python3 -m pytest tests/ -q`", "적용 검증 명령과 다릅니다"),
        ("nonzero", "- 결과: rc=0 · fixture green", "- 결과: rc=1 · 1 failed", "green이 아닙니다"),
    ];
    for (kind, from, to, expected) in cases {
        let flow_tmp = Flow::scratch("full-probe");
        let marker = flow_tmp.1.join("full-ran");
        let full = flow_tmp.1.join("full.sh");
        fake_exec::write_executable(&full, &format!("#!/bin/sh\ntouch {}\n", marker.display()));
        let full_text = full.display().to_string();
        let (flow, plan) = command_developer("record", &format!("command: {full_text}"), None, &[]);
        write_output(&plan.path, "developer");
        let text = std::fs::read_to_string(&plan.path).unwrap();
        std::fs::write(&plan.path, text.replacen(&from.replace("FULL", &full_text), to, 1)).unwrap();
        let error = refusal(flow.collect(&plan.path).value);
        assert!(error.contains(expected), "{kind}: {error}");
        assert!(!marker.exists(), "{kind}: 전체 회귀를 돌렸다");
    }
}

/// 고치지 않는 기존 시험을 `existing:` 으로 적으면 구현이 그 파일을 고치지 않아도 돌려받는다. 표지 없는 경로도 돌려받는다(diff 안
/// 대상 검사를 PM 판단으로 옮기지 않음, Python `test_t1086_initial_developer_accepts_an_existing_architect_target`(2)).
#[cfg(unix)]
#[test]
fn collect_developer_accepts_an_existing_architect_target() {
    for target in ["existing: tests/test_guard.py", "tests/test_guard.py"] {
        let scratch = Flow::scratch("guard");
        let guard = scratch.1.join("guard.sh");
        fake_exec::write_executable(&guard, "#!/bin/sh\ntest -f tests/test_guard.py && echo '1 passed'\n");
        let guard_text = guard.display().to_string();
        let (flow, plan) = command_developer_with_guard("existing", target, &guard_text);
        std::fs::write(flow.tree.join("app.py"), "VALUE = 1\n").unwrap();
        write_output(&plan.path, "developer");
        let called = flow.collect(&plan.path);
        assert!(called.value.as_ref().is_ok_and(|result| result.changed), "{target}: {:?}", called.value.err().map(|error| error.to_string()));
    }
}

#[cfg(unix)]
fn command_developer_with_guard(tag: &str, target: &str, guard: &str) -> (Flow, TicketCopyPlan) {
    let flow = Flow::pool(tag);
    std::fs::create_dir_all(flow.tree.join("tests")).unwrap();
    std::fs::write(flow.tree.join("tests/test_guard.py"), "def test_guard():\n    assert True\n").unwrap();
    flow.git(&flow.tree, &["add", "-A"]);
    flow.git(&flow.tree, &["commit", "-qm", "guard"]);
    let full = flow.tmp.join("full.sh");
    fake_exec::write_executable(&full, "#!/bin/sh\nexit 0\n");
    flow.set_verify(Some(&format!("command: {}", full.display())));
    let architect = flow.prepare("T-0001", "architect").value.unwrap();
    put_contract(&architect.path, &[("AT-002", target, guard, "1 passed")]);
    flow.collect(&architect.path).value.unwrap();
    let developer = flow.prepare("T-0001", "developer").value.unwrap();
    (flow, developer)
}

/// draft 티켓의 architect 돌려받기는 board 라운드를 바꾸고 run-dir 을 닫지만 board 커밋은 만들지 않는다(승격이 함께 올린다. Python
/// `test_t0928_recorded_seed_draft_collect_waits_for_promote` 의 돌려받기 몫. 승격은 board 명령 티켓 몫).
#[test]
fn collect_of_a_draft_architect_round_waits_for_promote() {
    let flow = Flow::pool("draft-collect");
    let plan = flow.prepare("T-0006", "architect").value.unwrap();
    let log = flow.board_log();
    flow.fill(&plan.path, "\n## 실측\n- 설계 완료\n");
    assert!(flow.collect(&plan.path).value.unwrap().changed);
    assert_eq!(flow.board_log(), log);
    assert!(flow.board_round("T-0006", "01-architect.md").unwrap().contains("설계 완료"));
    assert!(!plan.path.parent().unwrap().exists());
}

/// 미마감 raw 기록은 참고로만 붙고 판정은 그대로 거절이다(Python `test_unfinished_raw_record_is_a_hint_and_not_a_decision_input`).
#[test]
fn abandon_raw_record_is_a_hint_only() {
    let flow = Flow::pool("raw-hint");
    let plan = flow.prepare("T-0001", "architect").value.unwrap();
    let now = pm_infra::clock::now_utc(&pm_infra::clock::SystemClock);
    let record = format!(
        "{{\"version\": 1, \"records\": [{{\"id\": \"rawid01\", \"surface\": \"delegate\", \"harness\": \"codex\", \"model\": \"m\", \"role\": \"architect\", \"attempt\": \"1\", \"pid\": 999999999, \"started_at\": \"{}\", \"raw_path\": {}, \"finished_at\": null, \"ticket\": \"T-0001\"}}]}}",
        now.trim(),
        pm_pycompat::pyjson::dumps_str(&plan.path.parent().unwrap().display().to_string())
    );
    std::fs::write(flow.home.join(".project_manager/.local/raw_outputs.json"), record).unwrap();
    let error = refusal(flow.abandon(&plan.path, false, None, None).value);
    assert!(error.contains("참고(판정 입력 아님)") && error.contains("rawid01") && error.contains("종료 증거가 없습니다"), "{error}");
    assert!(plan.path.parent().unwrap().exists() && plan.board_path.exists());
}

/// 놓기의 기록 마감 덧붙이기가 실패하면 아무것도 지우지 않고, 고친 뒤 다시 실행이 처음부터 끝낸다(Python
/// `test_record_append_failure_converges_on_the_next_call`).
#[cfg(unix)]
#[test]
fn abandon_record_failure_converges_on_the_next_call() {
    use std::os::unix::fs::PermissionsExt;
    let flow = Flow::pool("abandon-record");
    let plan = flow.prepare("T-0001", "architect").value.unwrap();
    std::fs::set_permissions(flow.record_file(), std::fs::Permissions::from_mode(0o400)).unwrap();
    let error = refusal(flow.abandon(&plan.path, true, None, None).value);
    assert!(error.starts_with("위임 라운드 기록 append 실패: "), "{error}");
    assert!(plan.board_path.exists() && plan.path.parent().unwrap().exists());
    assert!(flow.records().last().unwrap().get("abandoned_at").is_none());
    std::fs::set_permissions(flow.record_file(), std::fs::Permissions::from_mode(0o600)).unwrap();
    let result = flow.abandon(&plan.path, true, None, None).value.unwrap();
    assert!(result.converged && result.board_removed && result.run_dir_removed);
}

/// 중간 순번 폐기도 산출을 그 자리에 옮기고 표시 줄을 붙인다 — 앞뒤 라운드의 바이트는 그대로다(Python
/// `test_discard_of_a_middle_ordinal_keeps_the_other_rounds_intact`).
#[test]
fn abandon_discard_of_a_middle_ordinal_keeps_the_other_rounds() {
    let flow = Flow::pool("discard-middle");
    let architect = advance(&flow, "T-0001", "architect");
    let architect_bytes = std::fs::read(&architect.board_path).unwrap();
    let target = flow.prepare("T-0001", "developer").value.unwrap();
    write_output(&target.path, "developer");
    let produced = std::fs::read_to_string(&target.path).unwrap();
    let reviewer = flow.prepare("T-0001", "code-reviewer").value.unwrap();
    let reviewer_bytes = std::fs::read(&reviewer.board_path).unwrap();
    let result = flow.abandon(&target.path, true, None, Some("잘못된 방향")).value.unwrap();
    assert!(result.converged && !result.board_removed, "{result:?}");
    let marker = pm_core::review_contract::pm_review_refused_line("developer");
    assert_eq!(std::fs::read_to_string(&target.board_path).unwrap(), format!("{produced}{marker}\n"));
    assert_eq!(std::fs::read(&architect.board_path).unwrap(), architect_bytes);
    assert_eq!(std::fs::read(&reviewer.board_path).unwrap(), reviewer_bytes);
}

/// 돌려받은 행·놓은 행·`owner_pid` 행이 섞여도 손상 경고 없이 조회하고 돌려받는다(Python `test_mixed_legacy_and_new_rows_stay_readable_and_harvestable`).
#[test]
fn copies_with_mixed_rows_stay_readable_and_collectable() {
    let flow = Flow::pool("mixed");
    flow.architect_done("T-0001");
    let abandoned = flow.prepare("T-0002", "architect").value.unwrap();
    flow.abandon(&abandoned.path, true, None, None).value.unwrap();
    let owned = flow
        .call(None, |ctx| {
            let cwd = CopyCwd::resolve(ctx, &flow.tree)?;
            prepare_ticket_copy(ctx, "T-0005", &PrepareRequest { role: "architect", cwd: &cwd, owner_pid: Some(4242), reopen_ordinal: None })
        })
        .value;
    // T-0005 는 discarded 라 준비가 거절된다 — owner_pid 행은 T-0002 의 다시 준비로 만든다.
    assert!(owned.is_err());
    let owned = flow
        .call(None, |ctx| {
            let cwd = CopyCwd::resolve(ctx, &flow.tree)?;
            prepare_ticket_copy(ctx, "T-0002", &PrepareRequest { role: "architect", cwd: &cwd, owner_pid: Some(4242), reopen_ordinal: None })
        })
        .value
        .unwrap();
    flow.fill(&owned.path, "\narchitect 계약\n");
    let listed = flow.call(None, |ctx| ticket_copy_records(&flow.home, ctx.out, None, false).unwrap());
    assert!(!listed.err.contains("손상"), "{}", listed.err);
    let tickets: std::collections::BTreeSet<String> = listed.value.iter().map(|row| row_text(row, "ticket")).collect();
    assert_eq!(tickets.into_iter().collect::<Vec<_>>(), ["T-0001", "T-0002"]);
    assert!(flow.collect(&owned.path).value.unwrap().changed);
    assert!(std::fs::read_to_string(&owned.board_path).unwrap().ends_with("architect 계약\n"));
}

/// 다시 연 리뷰 단계는 자기 자신이 앞서 선언한 ID 와 충돌하지 않고, 다른 라운드가 이미 쓴 ID 의 다시 선언은 거절이다(Python
/// `test_a_reopened_review_round_carries_its_own_findings_and_still_blocks_others`).
#[test]
fn collect_reopened_review_round_carries_its_own_findings() {
    let flow = Flow::pool("reopen-review");
    advance(&flow, "T-0001", "architect");
    advance(&flow, "T-0001", "developer");
    let review = flow.prepare("T-0001", "code-reviewer").value.unwrap();
    write_review_output(&review.path, &["F-001"], "T-0001", "./check.sh", "Python");
    let first = flow.collect(&review.path);
    assert!(first.value.is_ok(), "{:?}", first.value.err().map(|error| error.to_string()));
    let reopened = flow.prepare_with("T-0001", "code-reviewer", Some(3)).value.unwrap();
    assert!(std::fs::read_to_string(&reopened.path).unwrap().contains("F-001"));
    write_review_output(&reopened.path, &["F-001", "F-002"], "T-0001", "./check.sh", "Python");
    let second = flow.collect(&reopened.path);
    assert!(second.value.is_ok(), "{:?}", second.value.err().map(|error| error.to_string()));
    let landed = flow.board_round("T-0001", "03-code-reviewer.md").unwrap();
    assert!(landed.contains("F-001") && landed.contains("F-002"));
    assert_eq!(flow.round_names("T-0001"), ["01-architect.md", "02-developer.md", "03-code-reviewer.md"]);
    let developer = flow.rounds_dir("T-0001").join("02-developer.md");
    let mut text = std::fs::read_to_string(&developer).unwrap();
    text.push_str("\n- F-003 은 이 구현 단계가 이미 다뤘다\n");
    std::fs::write(&developer, text).unwrap();
    let again = flow.prepare_with("T-0001", "code-reviewer", Some(3)).value.unwrap();
    write_review_output(&again.path, &["F-001", "F-003"], "T-0001", "./check.sh", "Python");
    let refused = refusal(flow.collect(&again.path).value);
    assert!(refused.contains("finding ID 재선언: F-003"), "{refused}");
}

/// fix 돌려받기는 수락한 지적의 리뷰어 추가 회귀 명령을 돌리고 초록이 아니면 거절이다(Python `test_fix_collect_runs_the_reviewer_required_regression`).
#[cfg(unix)]
#[test]
fn collect_fix_runs_the_reviewer_required_regression() {
    let flow = Flow::pool("fix-red");
    let red = flow.tmp.join("red.sh");
    fake_exec::write_executable(&red, "#!/bin/sh\necho 'no module'\nexit 1\n");
    advance(&flow, "T-0001", "architect");
    advance(&flow, "T-0001", "developer");
    let review = flow.prepare("T-0001", "code-reviewer").value.unwrap();
    write_review_output(&review.path, &["F-001"], "T-0001", &red.display().to_string(), "green");
    let collected = flow.collect(&review.path);
    assert!(collected.value.is_ok(), "{:?}", collected.value.err().map(|error| error.to_string()));
    record_disposition(&flow, "T-0001", review.ordinal, Some("F-001"));
    let fix = flow.prepare("T-0001", "developer").value.unwrap();
    write_output(&fix.path, "developer");
    std::fs::create_dir_all(flow.tree.join("tests")).unwrap();
    std::fs::write(flow.tree.join("tests/test_review_regression.py"), "# reviewer contract target\n").unwrap();
    let refused = refusal(flow.collect(&fix.path).value);
    assert!(refused.contains("reviewer 추가 회귀 F-001"), "{refused}");
}

// ── 리뷰 회신과 수정 라운드 돌려받기의 거절(R4-10 이 받은 R4-08 본체 동작, 설계 계약 AT-011) ──────────

/// 엔진이 리뷰 빈 양식에 넣은 다음 ID 는 선언이 아니다 — 그 번호로 쓴 회신이 자기 자신과 충돌하지 않는다(Python
/// `test_a_reply_that_uses_the_seeded_finding_id_is_collected`).
#[test]
fn review_reply_with_the_seeded_finding_id_is_collected() {
    let flow = Flow::pool("seeded-id");
    let architect = flow.prepare("T-0001", "architect").value.unwrap();
    flow.fill(&architect.path, "\n앞선 논의의 F-003 을 이어 본다\n");
    flow.collect(&architect.path).value.unwrap();
    let developer = flow.prepare("T-0001", "developer").value.unwrap();
    flow.fill(&developer.path, "\n구현.\n");
    flow.collect(&developer.path).value.unwrap();
    let review = flow.prepare("T-0001", "code-reviewer").value.unwrap();
    assert_eq!(review.next_finding_id, "F-004");
    write_review(&review.path, &[Find::new("F-004", &green_command(), GREEN_EXPECTED)], &[]);
    assert!(flow.collect(&review.path).value.unwrap().changed);
    assert!(!review.run_dir.exists());
    assert!(std::fs::read_to_string(&review.board_path).unwrap().replace(' ', "").contains("\"id\":\"F-004\""));
}

/// verify 블록을 읽지 못하면 돌려받기는 거절이고(board·run-dir 그대로), 빈 양식의 행을 지운 산출도 거절이다. 자리표시자 그대로인
/// 행은 돌려받고 판정면이 태만으로 짚는다. 행을 되돌린 사본은 같은 경로로 돌려받는다(Python
/// `test_collect_refuses_a_developer_round_whose_verify_block_is_malformed`, `test_collect_refuses_a_round_that_deleted_a_seeded_verify_row`).
#[test]
fn fix_collect_refuses_an_unreadable_or_shrunk_verify_block() {
    let flow = Flow::pool("verify-malformed");
    let fix = fix_round(&flow, &[Find::new("F-001", &green_command(), GREEN_EXPECTED)]);
    let seed = std::fs::read_to_string(&fix.path).unwrap();
    assert!(seed.split(&format!("```{}", pm_core::review::PM_REVIEW_VERIFY_BLOCK)).nth(1).unwrap().contains("\"id\":\"F-001\""), "{seed}");
    let reserved = std::fs::read(&fix.board_path).unwrap();
    std::fs::write(&fix.path, format!("{}\n실산출\n", seed.replace("\"verifications\"", "\"verifications"))).unwrap();
    let refused = refusal(flow.collect(&fix.path).value);
    assert!(refused.contains("블록을 읽지 못했습니다"), "{refused}");
    assert_eq!(std::fs::read(&fix.board_path).unwrap(), reserved);
    assert!(fix.run_dir.exists());
    let produced = format!("{}\n## 메모\n- 산문만 정리했다\n", without_verify(&seed));
    std::fs::write(&fix.path, &produced).unwrap();
    let deleted = refusal(flow.collect(&fix.path).value);
    assert!(deleted.contains("verify 행을 지웠습니다"), "{deleted}");
    assert_eq!(std::fs::read(&fix.board_path).unwrap(), reserved);
    assert_eq!(std::fs::read_to_string(&fix.path).unwrap(), produced);
    std::fs::write(&fix.path, format!("{seed}\n실산출\n")).unwrap();
    assert!(flow.collect(&fix.path).value.unwrap().changed);
    assert_eq!(template(&flow).missing, ["F-001"]);

    let flow = Flow::pool("verify-restored");
    let fix = fix_round(&flow, &[Find::new("F-001", &green_command(), GREEN_EXPECTED)]);
    let seed = std::fs::read_to_string(&fix.path).unwrap();
    std::fs::write(&fix.path, format!("{}\n## 메모\n- 산문만\n", without_verify(&seed))).unwrap();
    assert!(refusal(flow.collect(&fix.path).value).contains("verify 행을 지웠습니다"));
    std::fs::write(&fix.path, format!("{}\n## 메모\n- 행을 되돌렸다\n", seed.replacen(MACHINE_PLACEHOLDER, "true", 1))).unwrap();
    assert!(flow.collect(&fix.path).value.unwrap().changed);
    assert!(!fix.run_dir.exists());
}

/// 금지 토큰이 든 확인 명령은 실행 전에 거절이다 — 셸 해석이 열리지 않는다(Python
/// `test_collect_refuses_a_verify_command_outside_the_safety_boundary`).
#[test]
fn fix_collect_refuses_a_verify_command_outside_the_safety_boundary() {
    let flow = Flow::pool("verify-boundary");
    let fix = fix_round(&flow, &[Find::new("F-001", &green_command(), GREEN_EXPECTED), Find::new("F-002", &green_command(), GREEN_EXPECTED)]);
    write_verify(
        &fix.path,
        &[verify_row("F-001", true, &format!("{} | tee out.txt", green_command()), GREEN_EXPECTED, ""), verify_row("F-002", true, &green_command(), GREEN_EXPECTED, "")],
    );
    let refused = refusal(flow.collect(&fix.path).value);
    assert!(refused.contains("금지 토큰"), "{refused}");
    assert!(fix.run_dir.exists());
    assert!(!flow.tree.join("out.txt").exists());
}

/// 리뷰 회신이 앞 라운드에 이미 나온 ID 를 다시 선언하면(확인과 함께든 혼자든) 돌려받지 않고(board·기록·run-dir 그대로), 새 ID 로
/// 고친 사본은 같은 경로로 돌려받는다. 첫 리뷰 라운드는 확인할 앞 지적이 없어 자기 확인도, 없는 ID 확인도 거절이다(Python
/// `test_redeclared_prior_finding_id_is_refused_at_collect`, `test_first_review_round_confirming_its_own_finding_is_refused_at_collect`
/// 의 흐름 몫. 같은 역할 앞 라운드의 확인 몫은 `pm-core/tests/review_collect_rules.rs`).
#[test]
fn review_collect_refuses_redeclaration_and_first_round_confirmations() {
    let flow = Flow::pool("redeclare");
    let architect = flow.prepare("T-0001", "architect").value.unwrap();
    flow.fill(&architect.path, "\n앞선 논의의 F-007 을 이어 본다\n");
    flow.collect(&architect.path).value.unwrap();
    let developer = flow.prepare("T-0001", "developer").value.unwrap();
    flow.fill(&developer.path, "\n구현.\n");
    flow.collect(&developer.path).value.unwrap();
    let review = flow.prepare("T-0001", "code-reviewer").value.unwrap();
    let reserved = std::fs::read(&review.board_path).unwrap();
    let log = flow.board_log();
    let cases: [(&[&str], &[&str], &str); 4] = [
        (&["F-007"], &[], "finding ID 재선언: F-007"),
        (&["F-008", "F-009"], &["F-008", "F-009"], "F-008, F-009"),
        (&["F-008"], &["F-050"], "confirmation 대상 finding 부재: F-050"),
        (&["F-007"], &["F-007"], "F-007"),
    ];
    for (ids, confirmed, expected) in cases {
        let finds: Vec<Find> = ids.iter().map(|id| Find::new(id, &green_command(), GREEN_EXPECTED)).collect();
        write_review(&review.path, &finds, confirmed);
        let refused = refusal(flow.collect(&review.path).value);
        assert!(refused.contains(expected), "{ids:?} {confirmed:?}: {refused}");
        assert_eq!(std::fs::read(&review.board_path).unwrap(), reserved);
        assert!(review.run_dir.exists() && review.path.exists());
        assert_eq!(row_text(flow.records().last().unwrap(), "collected_at"), "null");
        assert_eq!(flow.board_log(), log);
    }
    write_review(&review.path, &[Find::new("F-008", &green_command(), GREEN_EXPECTED)], &[]);
    assert!(flow.collect(&review.path).value.unwrap().changed);
    assert!(!review.run_dir.exists());
}
