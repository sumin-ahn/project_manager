//! 추가 리뷰어 돌려받기·티켓 본문 흐름 시험(설계 13.3절) — `test_additional_reviewer_ticket_collect.py`·`_ticket_body.py`·
//! `test_pm_review_block_form.py`·`test_review_round_dev_evidence.py` 의 추가 리뷰어 명령 몫과 D8.

use crate::reviewer_command::AdditionalReviewArgs;
use crate::reviewer_command_tests::{answers, base_args, decision, disposition_block, finding, not_found, review_block, some, ReviewFlow, PASS};
use pm_core::exit::Exit;

const TOUCHES: &str = "touches:\n  - work/code_1/x.py\n";

fn ticket_run(ticket: &str) -> AdditionalReviewArgs {
    AdditionalReviewArgs { ticket: some(ticket), ..base_args() }
}

fn home_with_ticket(tag: &str, body: &str) -> ReviewFlow {
    let home = ReviewFlow::new(tag);
    home.ticket("T-0001", "open", TOUCHES, body);
    // 돌려받기 시험은 같은 티켓을 여러 라운드 돈다(마무리 상한은 흐름 시험이 따로 본다).
    home.add_conf("additional_reviewer.rounds_max=20");
    home
}

/// 받은 프롬프트(codex 는 표준 입력).
fn prompt_of(ran: &crate::reviewer_command_tests::Ran) -> String {
    ran.specs[0].stdin.clone().unwrap_or_default()
}

/// Python `test_rejected_round_lands_as_a_round_file_and_accepted_finding`·`test_finding_zero_pass_round_needs_only_the_compact_pm_acceptance` —
/// 회신이 `additional-reviewer` 라운드 파일(머리 + 빈 줄 + 회신 그대로)로 돌아오고 board 에 커밋된다. 판정 종료 코드는 그대로다.
#[test]
fn reviewed_rounds_land_as_round_files_with_a_board_commit() {
    let home = home_with_ticket("rc-land", "본문\n");
    let reply = review_block(&[finding("X-001")]);
    let ran = home.run(&ticket_run("T-0001"), vec![answers(&reply)]);
    assert_eq!(ran.exit(), Exit::Rejected, "{}", ran.err);
    let file = home.flow.round_names("T-0001");
    assert_eq!(file, ["01-additional-reviewer.md"]);
    let text = home.flow.board_round("T-0001", "01-additional-reviewer.md").unwrap();
    assert!(text.starts_with("## 추가 리뷰 (additional-reviewer · ") && text.ends_with(&format!("\n\n{reply}")), "{text}");
    assert!(ran.err.contains("[additional-reviewer] 라운드 돌려받음: T-0001 additional-reviewer[1] → "), "{}", ran.err);
    assert_eq!(home.flow.board_log()[0], "additional-reviewer T-0001 additional-reviewer");
    let pass = home.run(&ticket_run("T-0001"), vec![answers(&review_block(&[]))]);
    assert_eq!(pass.exit(), Exit::Success, "{}", pass.err);
    assert_eq!(home.flow.round_names("T-0001"), ["01-additional-reviewer.md", "02-additional-reviewer.md"], "다음 순번");
}

/// Python `test_prompt_carries_the_next_finding_id_from_the_round_files`·`test_review_ticket_shaped_run_advances_the_finding_id_across_rounds`·
/// `test_prompt_requires_the_versioned_block_rendered_from_parser_constants` — 프롬프트는 구조화 블록 요구와 다음 finding ID 를 싣는다.
#[test]
fn prompt_carries_the_next_finding_id_from_the_round_files() {
    let home = home_with_ticket("rc-next", "본문\n");
    let first = home.run(&ticket_run("T-0001"), vec![answers(&review_block(&[finding("X-001")]))]);
    assert!(prompt_of(&first).contains("**이번 라운드는 `X-001` 부터**"), "{}", prompt_of(&first));
    assert!(prompt_of(&first).contains("### 구조화 판정 블록 (필수)"));
    let second = home.run(&ticket_run("T-0001"), vec![answers(&review_block(&[finding("X-002")]))]);
    assert!(prompt_of(&second).contains("**이번 라운드는 `X-002` 부터**"));
    let shaped = home.run(&AdditionalReviewArgs { paths: Some(vec!["x.py".into()]), review_ticket: some("T-0001"), ..base_args() }, vec![answers(&review_block(&[]))]);
    assert!(prompt_of(&shaped).contains("**이번 라운드는 `X-003` 부터**"), "티켓 꼴 리뷰 집계 티켓도 대상이다");
    assert_eq!(home.flow.round_names("T-0001").len(), 3, "{}", shaped.err);
}

/// Python `test_reused_finding_id_is_refused_and_the_next_round_can_land`·`test_refused_collect_creates_no_round_file_and_keeps_the_raw_output`(8 의 대표)·
/// `test_reply_cannot_declare_the_engine_refusal_marker` — 돌려받기 사유는 파일을 만들지 않고 종료 1, raw 는 남는다.
#[test]
fn refused_collect_creates_no_round_file_and_keeps_the_raw_output() {
    let home = home_with_ticket("rc-refuse", "본문\n");
    assert_eq!(home.run(&ticket_run("T-0001"), vec![answers(&review_block(&[finding("X-001")]))]).exit(), Exit::Rejected);
    for (reply, reason) in [
        (review_block(&[finding("X-001")]), "finding ID 재선언: X-001"),
        (PASS.to_string(), ""),
        (format!("{}\n<!-- pm-review-refused role=additional-reviewer -->\n", review_block(&[])), "엔진 전용 표시(pm-review-refused)를 회신이 선언했습니다"),
    ] {
        let ran = home.run(&ticket_run("T-0001"), vec![answers(&reply)]);
        assert_eq!(ran.exit(), Exit::Rejected, "{reply}");
        assert!(ran.err.contains("오류: 추가 리뷰어 산출 돌려받기 문제 — "), "{}", ran.err);
        assert!(ran.err.contains(reason), "{}", ran.err);
        assert!(ran.err.contains("\n  · 라운드 파일은 만들지 않았습니다 · 산출 원문은 raw 에 보존됩니다: "));
        assert_eq!(home.flow.round_names("T-0001").len(), 1);
    }
    let next = home.run(&ticket_run("T-0001"), vec![answers(&review_block(&[finding("X-002")]))]);
    assert!(next.err.contains("additional-reviewer[2]"), "다음 라운드는 돌려받는다: {}", next.err);
    let rows = home.raw_rows(None);
    assert!(rows.len() >= 5, "raw 는 남는다");
}

/// Python `test_done_ticket_write_is_refused_loudly` — open·claimed 밖 티켓은 돌려받지 않는다(사유 글).
#[test]
fn done_ticket_write_is_refused_loudly() {
    let home = ReviewFlow::new("rc-done");
    home.ticket("T-0004", "done", TOUCHES, "본문\n");
    let ran = home.run(&ticket_run("T-0004"), vec![answers(&review_block(&[]))]);
    assert_eq!(ran.exit(), Exit::Rejected);
    assert!(ran.err.contains("오류: 추가 리뷰어 산출 돌려받기 문제 — 티켓 라운드 기록 실패: additional-reviewer 라운드 기록은 open/claimed 티켓만 허용: T-0004 in done/"), "{}", ran.err);
}

/// Python `test_free_form_review_ticket_without_ticket_collects_nothing`·`test_ticket_shaped_review_ticket_missing_from_the_board_says_why`·
/// `test_paths_only_run_collects_nothing`·`test_spawn_face_shape_e_paths_review_ticket_without_ticket_is_silent`.
#[test]
fn collection_targets() {
    let home = ReviewFlow::new("rc-target");
    let paths = || Some(vec!["x.py".to_string()]);
    let free = home.run(&AdditionalReviewArgs { paths: paths(), review_ticket: some("자유 이름"), ..base_args() }, vec![answers(&review_block(&[]))]);
    assert_eq!(free.exit(), Exit::Success);
    assert!(!free.err.contains("돌려받"), "자유 이름은 조용하다: {}", free.err);
    let missing = home.run(&AdditionalReviewArgs { paths: paths(), review_ticket: some("T-0999"), ..base_args() }, vec![answers(&review_block(&[]))]);
    assert_eq!(missing.exit(), Exit::Success);
    assert!(missing.err.contains("경고: 추가 리뷰어 산출 돌려받지 않음 — 리뷰 집계 티켓 T-0999 를 보드에서 찾지 못해 돌려받지 않았습니다: ticket T-0999 을 해소된 board에서 찾지 못했습니다: "), "{}", missing.err);
    let opt_out = home.run(&AdditionalReviewArgs { paths: paths(), no_review_ticket: true, ..base_args() }, vec![answers(&review_block(&[]))]);
    assert!(!opt_out.err.contains("돌려받"));
}

/// Python `test_reviewer_failure_reports_that_nothing_was_collected` — 회신이 없으면 라운드 파일을 만들지 않고 그렇게 말한다.
#[test]
fn reviewer_failure_reports_that_nothing_was_collected() {
    let home = home_with_ticket("rc-fail", "본문\n");
    for script in [not_found(), crate::harness::delegate_fixture::Script::Exit { rc: 2, stdout: String::new(), stderr: "boom\n".into(), events_at: vec![0.0], exit_at: 0.0 }] {
        let ran = home.run(&ticket_run("T-0001"), vec![script]);
        assert_eq!(ran.exit(), Exit::Rejected);
        assert!(ran.err.contains("경고: 추가 리뷰어 산출 돌려받지 않음 — T-0001: 이번 라운드는 리뷰어 회신을 받지 못했습니다(호출 실패·타임아웃). 산출 없음이라 라운드 파일을 만들지 않습니다 · raw="), "{}", ran.err);
    }
    assert!(home.flow.round_names("T-0001").is_empty());
}

/// Python `test_crlf_reply_keeps_its_bytes_in_the_round_file` — 회신의 `\r\n` 은 그대로(W5).
#[test]
fn crlf_reply_keeps_its_bytes_in_the_round_file() {
    let home = home_with_ticket("rc-crlf", "본문\n");
    let reply = review_block(&[]).replace('\n', "\r\n");
    let ran = home.run(&ticket_run("T-0001"), vec![answers(&reply)]);
    assert_eq!(ran.exit(), Exit::Success, "{}", ran.err);
    let bytes = std::fs::read(home.flow.rounds_dir("T-0001").join("01-additional-reviewer.md")).unwrap();
    assert!(String::from_utf8(bytes).unwrap().ends_with(&format!("\n\n{reply}")));
}

/// D8 — `--ticket`(없는 티켓)과 `--paths` 를 함께 주면 리뷰어를 부르기 전에 거절(예약·raw 0). Python `test_ticket_and_paths_missing_body_warns_and_keeps_recovery_channel`
/// 를 바꿔 옮김(P3).
#[test]
fn missing_ticket_body_is_refused_before_the_call() {
    let home = ReviewFlow::new("rc-d8");
    for dry_run in [false, true] {
        let ran = home.run(&AdditionalReviewArgs { ticket: some("T-0999"), paths: Some(vec!["x.py".into()]), dry_run, ..base_args() }, vec![answers(PASS)]);
        assert_eq!(ran.exit(), Exit::Rejected);
        assert!(ran.err.contains("오류: 검토 대상 티켓 본문 로딩 실패 — ticket T-0999 을 해소된 board에서 찾지 못했습니다: "), "{}", ran.err);
        assert_eq!((ran.launches, home.record_path().exists(), home.raw_rows(None).len()), (0, false, 0));
    }
    // 돌려받을 대상(티켓 꼴 리뷰 집계 티켓)의 머리말이 깨졌어도 호출 전 거절이다(첫 finding ID 로 안내하지 않는다).
    let broken = home.flow.board.join("tickets/open/T-0007-t.md");
    std::fs::write(&broken, "---\nid: T-0007\n# 닫히지 않음\n").unwrap();
    let ran = home.run(&AdditionalReviewArgs { paths: Some(vec!["x.py".into()]), review_ticket: some("T-0007"), ..base_args() }, vec![answers(PASS)]);
    assert_eq!(ran.exit(), Exit::Rejected);
    assert!(ran.err.contains("오류: 검토 대상 티켓 본문 로딩 실패 — "), "{}", ran.err);
    assert_eq!(ran.launches, 0);
}

/// Python `test_ticket_dry_run_prompt_includes_full_body_without_frontmatter`·`test_real_send_prompt_includes_ticket_body_without_frontmatter`·
/// `test_paths_only_prompt_does_not_include_ticket_body`·`test_paths_and_review_ticket_without_ticket_states_body_is_unassembled`·
/// `test_ticket_body_selection_without_rounds_is_byte_identical`.
#[test]
fn ticket_body_enters_the_prompt_without_frontmatter() {
    let home = home_with_ticket("rc-body", "## 목표\n목표 글\n");
    let dry = home.run(&AdditionalReviewArgs { dry_run: true, ..ticket_run("T-0001") }, vec![]);
    assert_eq!(dry.exit(), Exit::Success, "{}", dry.err);
    assert!(dry.out.contains("### 검토 대상 티켓 본문 (T-0001)\n# T-0001\n\n## 목표\n목표 글\n\n"), "{}", dry.out);
    assert!(!dry.out.contains("title: 제목"));
    let body_bytes = "# T-0001\n\n## 목표\n목표 글\n".len();
    assert!(dry.out.contains(&format!("ticket_body_bytes: {body_bytes} · 생략 라운드: 0개\n")), "{}", dry.out);
    let real = home.run(&ticket_run("T-0001"), vec![answers(&review_block(&[]))]);
    assert!(prompt_of(&real).contains("### 검토 대상 티켓 본문 (T-0001)\n# T-0001\n"));
    let paths_only = home.run(&AdditionalReviewArgs { paths: Some(vec!["x.py".into()]), review_ticket: some("T-0001"), dry_run: true, ..base_args() }, vec![]);
    assert!(paths_only.out.contains("ticket_body: 미조립 — 이번 리뷰어 입력에 검토 대상 티켓 본문이 실리지 않습니다"));
    assert!(!paths_only.out.contains("### 검토 대상 티켓 본문"));
}

/// Python `test_ticket_body_selection_keeps_only_the_last_round_per_role`·`test_ticket_body_selection_includes_the_whole_spec`·
/// `test_ticket_and_paths_header_uses_body_source_ticket_id` — 생략 라운드가 있으면 선별 머리 + 빈 줄 + 선별 글.
#[test]
fn ticket_body_selection_header_when_rounds_are_omitted() {
    let home = home_with_ticket("rc-select", "명세 전문\n");
    home.round_file("T-0001", 1, "architect", "설계 1\n");
    home.round_file("T-0001", 2, "developer", "구현 1\n");
    home.round_file("T-0001", 3, "developer", "구현 2\n");
    let dry = home.run(&AdditionalReviewArgs { dry_run: true, paths: Some(vec!["x.py".into()]), ..ticket_run("T-0001") }, vec![]);
    assert_eq!(dry.exit(), Exit::Success, "{}", dry.err);
    assert!(dry.out.contains("### 검토 대상 티켓 본문 (T-0001)\nid=T-0001 · title=제목 T-0001 · touches=[work/code_1/x.py] · estimate=(미상)\n\n"), "{}", dry.out);
    assert!(dry.out.contains("생략 라운드: 1개"), "{}", dry.out);
    assert!(dry.out.contains("구현 2") && !dry.out.contains("구현 1\n") && dry.out.contains("명세 전문"));
}

/// Python `test_malformed_rounds_directory_fails_loud_without_sending`·`test_a_malformed_existing_round_does_not_open_the_check` 의 차단 몫.
#[test]
fn malformed_rounds_directory_fails_loud_without_sending() {
    let home = home_with_ticket("rc-badrounds", "본문\n");
    std::fs::create_dir_all(home.flow.rounds_dir("T-0001")).unwrap();
    std::fs::write(home.flow.rounds_dir("T-0001").join("garbage-name.md"), "x").unwrap();
    let ran = home.run(&ticket_run("T-0001"), vec![answers(PASS)]);
    assert_eq!(ran.exit(), Exit::Rejected);
    assert!(ran.err.contains("오류: 검토 대상 티켓 본문 로딩 실패 — 티켓 라운드 사이드카가 손상돼 리뷰 입력을 조립할 수 없습니다: "), "{}", ran.err);
    assert_eq!((ran.launches, home.record_path().exists()), (0, false));
}

/// 처분 선언 성공과 교체(M3) — 두 줄 출력, 이전 선언 교체 고지, 표식 `clear`(Python `test_both_review_channels_refuse_redeclaration_with_the_same_verdict` 의
/// 추가 리뷰어 몫·`test_disposition_template_targets_the_external_channel`).
#[test]
fn resolve_review_declares_then_replaces() {
    let home = ReviewFlow::new("rc-declare");
    home.seed_declarable("T-0002");
    let args = AdditionalReviewArgs { resolve_review: some("T-0002"), pm_verified: true, ..base_args() };
    let first = home.run(&args, vec![]);
    assert_eq!(first.exit(), Exit::Success, "{}", first.err);
    assert_eq!(
        first.out,
        format!(
            "리뷰 집계 티켓 처분 선언: T-0002 · 남은 must_fix 1건 · pm-verified(PM 기계 확인 해소·reviewer 재투입 없음)\n  · 기록 파일: {}\n",
            crate::paths::display(&home.record_path())
        )
    );
    assert_eq!(std::fs::read_to_string(home.home().join(".project_manager/.local/release-must-fix")).unwrap(), "clear\n");
    let resolution = home.entry_field("T-0002", "resolution").unwrap();
    assert_eq!(resolution.get("kind").and_then(pm_pycompat::pyjson::JValue::as_str), Some("pm-verified"));
    let second = home.run(&args, vec![]);
    assert_eq!(second.exit(), Exit::Success);
    assert_eq!(second.err, "이전 처분 선언을 교체합니다: pm-verified(PM 기계 확인 해소·reviewer 재투입 없음)\n");
    // accepted 남은 지적이 있으면 선언하지 않는다.
    home.ticket("T-0002", "open", "", &disposition_block(1, &[decision("X-001", "accepted")], "additional-reviewer"));
    let refused = home.run(&args, vec![]);
    assert_eq!(refused.exit(), Exit::Rejected);
    assert!(refused.err.starts_with("오류: 리뷰 집계 티켓 T-0002 에는 pm-verified 처분을 선언할 수 없습니다 — "), "{}", refused.err);
}

/// 혼합 채널 구성(내부 F-001, 추가 X-001 이 모두 accepted, 개발 라운드 확인 행 하나)에서 처분 선언은 자기 채널(추가 리뷰어)의
/// 기계 확인만 본다. 내부 채널만 확인되면 선언을 거절하고 기록에 처분을 쓰지 않는다(Python
/// `test_additional_declaration_is_refused_when_only_the_internal_channel_is_confirmed`). 추가 채널이 확인되면 같은 구성이 열린다.
#[test]
fn resolve_review_sees_only_its_own_channel_confirmation() {
    for (tag, machine_internal) in [("rc-chan-int", true), ("rc-chan-add", false)] {
        let home = ReviewFlow::new(tag);
        let machine = if machine_internal { "F-001" } else { "X-001" };
        home.round_file("T-0003", 1, "code-reviewer", &review_block(&[finding("F-001")]));
        home.round_file("T-0003", 2, "additional-reviewer", &review_block(&[finding("X-001")]));
        home.round_file(
            "T-0003",
            3,
            "developer",
            &format!(
                "```pm-review-verify-v1\n{{\"version\": 1, \"verifications\": [{{\"id\": \"{machine}\", \"machine_verifiable\": true, \"command\": \"echo hi\", \"expected\": \"hi\", \"before\": \"bye\", \"reason\": \"\"}}]}}\n```\n"
            ),
        );
        let (confirm_role, confirm_id) = if machine_internal { ("additional-reviewer", "X-001") } else { ("code-reviewer", "F-001") };
        home.round_file("T-0003", 4, confirm_role, &confirmation_block(&[], &[confirm_id]));
        home.ticket(
            "T-0003",
            "claimed",
            "",
            &format!(
                "{}{}```pm-review-confirmation-v1\n{{\"version\": 1, \"round\": 3, \"confirmations\": [{{\"id\": \"{machine}\", \"status\": \"resolved\", \"command\": \"echo hi\", \"observed\": \"hi\"}}]}}\n```\n",
                disposition_block(1, &[decision("F-001", "accepted")], "code-reviewer"),
                disposition_block(2, &[decision("X-001", "accepted")], "additional-reviewer"),
            ),
        );
        home.seed_records(
            r#"{"T-0003": {"count": 1, "sequence": 1, "resolution": null, "records": [{"id": "a", "sequence": 1, "verdict": true}], "rounds": [{"ts": "2026-08-01T01:00:01+00:00", "id": "a", "sequence": 1, "started_at": "s", "target_rev": null, "verdict": 1, "must_fix": 1, "suggestions": null}]}}"#,
        );
        let args = AdditionalReviewArgs { resolve_review: some("T-0003"), pm_verified: true, ..base_args() };
        let ran = home.run(&args, vec![]);
        assert_eq!(ran.launches, 0, "처분 선언은 리뷰어를 띄우지 않는다");
        let resolution = home.entry_field("T-0003", "resolution");
        if machine_internal {
            assert_eq!(ran.exit(), Exit::Rejected, "{}", ran.err);
            assert!(ran.err.contains("additional-reviewer 채널의 기계 확인"), "{}", ran.err);
            assert!(!ran.err.contains("code-reviewer 채널의 기계 확인"), "{}", ran.err);
            assert_eq!(resolution, Some(pm_pycompat::pyjson::JValue::Null));
        } else {
            assert_eq!(ran.exit(), Exit::Success, "{}", ran.err);
            assert_eq!(resolution.and_then(|r| r.get("kind").and_then(|k| k.as_str().map(str::to_string))).as_deref(), Some("pm-verified"));
        }
    }
}


fn confirmation_block(findings: &[String], confirmed: &[&str]) -> String {
    let rows: Vec<String> = confirmed.iter().map(|id| format!(r#"{{"id": "{id}", "status": "resolved", "evidence": "재검토 결과 해소 확인"}}"#)).collect();
    let verdict = if findings.is_empty() { "판정: 통과\n\n## must-fix\n- 없음\n\n" } else { "판정: 반려\n\n## must-fix\n- 구조화 finding 참조\n\n" };
    format!("{verdict}```pm-review-v1\n{{\"version\": 3, \"findings\": [{}], \"confirmations\": [{}]}}\n```\n", findings.join(", "), rows.join(", "))
}

/// 확인 라운드(Python `test_confirmation_round_may_reference_existing_ids`·`test_confirmation_round_resolves_the_finding_out_of_the_accepted_findings`·
/// `test_confirmation_of_an_unharvested_id_is_refused`·`test_hallucinated_confirmation_target_is_refused`·
/// `test_self_confirmed_new_finding_is_refused_and_the_next_round_can_land`) — 돌려받은 ID 만 확인할 수 있다.
#[test]
fn confirmation_rounds_reference_only_harvested_ids() {
    let home = home_with_ticket("rc-confirm", "본문\n");
    assert_eq!(home.run(&ticket_run("T-0001"), vec![answers(&review_block(&[finding("X-001")]))]).exit(), Exit::Rejected);
    for (reply, reason) in [
        (confirmation_block(&[], &["X-009"]), "X-009"),
        (confirmation_block(&[], &["F-001"]), "F-001"),
        (confirmation_block(&[finding("X-002")], &["X-002"]), "X-002"),
    ] {
        let ran = home.run(&ticket_run("T-0001"), vec![answers(&reply)]);
        assert!(ran.err.contains("오류: 추가 리뷰어 산출 돌려받기 문제 — ") && ran.err.contains(reason), "{}", ran.err);
        assert_eq!(home.flow.round_names("T-0001").len(), 1);
    }
    home.ticket("T-0001", "open", TOUCHES, &disposition_block(1, &[decision("X-001", "accepted")], "additional-reviewer"));
    let confirmed = home.run(&ticket_run("T-0001"), vec![answers(&confirmation_block(&[], &["X-001"]))]);
    assert_eq!(confirmed.exit(), Exit::Success, "{}", confirmed.err);
    assert_eq!(home.flow.round_names("T-0001"), ["01-additional-reviewer.md", "02-additional-reviewer.md"]);
    assert!(home.flow.board_round("T-0001", "02-additional-reviewer.md").unwrap().contains("\"status\": \"resolved\""));
}

/// 프롬프트 뼈대(Python `test_prompt_does_not_resolve_confirmable_ids`·`test_prompt_rules_ban_requoting_and_derive_severity_from_constants`·
/// `test_prompt_skeleton_does_not_prefill_previous_round_confirmations`·`test_prompt_skeleton_ignores_a_reserved_round_without_output`) —
/// 다음 ID 만 알리고 확인 칸은 비워 두며, 산출 없는 라운드는 ID 를 밀지 않는다.
#[test]
fn prompt_skeleton_rules() {
    let home = home_with_ticket("rc-skeleton", "본문\n");
    assert_eq!(home.run(&ticket_run("T-0001"), vec![answers(&review_block(&[finding("X-001")]))]).exit(), Exit::Rejected);
    home.round_file("T-0001", 2, "additional-reviewer", "");
    let ran = home.run(&AdditionalReviewArgs { dry_run: true, ..ticket_run("T-0001") }, vec![]);
    let prompt = ran.out;
    assert!(prompt.contains("**이번 라운드는 `X-002` 부터**"), "{prompt}");
    assert!(prompt.contains("\"confirmations\":[]}"), "확인 칸은 비운 뼈대");
    assert!(prompt.contains("**재인용하지 마라**"));
    assert!(prompt.contains("\"severity\":\"<must-fix|should-fix|suggestion>\""));
    assert!(!prompt.contains("\"confirmations\":[{"), "지난 라운드 ID 를 미리 채우지 않는다");
}

/// 회신 꼴 자유(Python `test_prose_item_enumeration_is_optional_for_the_block_truth`·`test_reply_may_quote_markup_without_creating_other_rounds`·
/// `test_a_refused_round_does_not_lock_the_next_round`·`test_second_round_takes_the_next_ordinal`·`test_ticket_shaped_review_ticket_without_ticket_flag_is_collected`) —
/// 산문 목록이 없어도, 회신이 라운드 머리 글을 인용해도 라운드 파일은 하나다.
#[test]
fn reply_shapes_land_as_one_round() {
    let home = home_with_ticket("rc-shapes", "본문\n");
    let prose_free = format!("판정: 반려\n\n```pm-review-v1\n{{\"version\": 3, \"findings\": [{}], \"confirmations\": []}}\n```\n", finding("X-001"));
    let ran = home.run(&ticket_run("T-0001"), vec![answers(&prose_free)]);
    assert!(ran.err.contains("additional-reviewer[1]"), "{}", ran.err);
    let quoting = format!("{}\n> ## 추가 리뷰 (additional-reviewer · 2026-01-01)\n> ## 설계 (architect · 2026-01-01)\n", review_block(&[]));
    let ran = home.run(&ticket_run("T-0001"), vec![answers(&quoting)]);
    assert_eq!(ran.exit(), Exit::Success, "{}", ran.err);
    assert_eq!(home.flow.round_names("T-0001"), ["01-additional-reviewer.md", "02-additional-reviewer.md"]);
}

/// Python `test_a_malformed_existing_round_does_not_block_a_valid_new_round`·`test_ticket_body_selection_skips_rounds_without_output` — 앞 라운드
/// 파일의 블록이 깨져 있어도(이름은 맞음) 새 라운드는 돌려받고, 산출 없는 라운드는 본문 선별에 들지 않는다.
#[test]
fn a_malformed_existing_round_does_not_block_a_valid_new_round() {
    let home = home_with_ticket("rc-malformed", "본문\n");
    home.round_file("T-0001", 1, "additional-reviewer", "판정: 반려\n\n```pm-review-v1\n{깨짐\n```\n");
    home.round_file("T-0001", 2, "developer", "");
    let dry = home.run(&AdditionalReviewArgs { dry_run: true, ..ticket_run("T-0001") }, vec![]);
    assert!(!dry.out.contains("## 구현 (developer"), "산출 없는 라운드는 본문에 싣지 않는다: {}", dry.out);
    let ran = home.run(&ticket_run("T-0001"), vec![answers(&review_block(&[]))]);
    assert_eq!(ran.exit(), Exit::Success, "{}", ran.err);
    assert!(ran.err.contains("additional-reviewer[3]"), "{}", ran.err);
}

/// D18·Python `test_non_skew_runtime_error_is_not_swallowed`·`test_rounds_function_error_becomes_a_collect_problem_not_a_traceback` 를 바꿔 옮김 —
/// 라운드 폴더 자리가 파일이면 본문 준비는 라운드 없음으로 읽고 리뷰어를 부르지만, 돌려받기의 OS 실패는 사유 글로 삼키지 않고 엔진 오류다.
/// 요약과 예약 마감은 그 앞에 끝났다.
#[test]
fn rounds_place_failure_is_not_swallowed() {
    let home = home_with_ticket("rc-roundsfile", "본문\n");
    std::fs::create_dir_all(home.flow.rounds_dir("T-0001").parent().unwrap()).unwrap();
    std::fs::write(home.flow.rounds_dir("T-0001"), "x").unwrap();
    let ran = home.run(&ticket_run("T-0001"), vec![answers(&review_block(&[]))]);
    assert!(ran.engine_error().starts_with("[엔진 오류] FileExistsError: "), "{}", ran.engine_error());
    assert!(ran.out.contains("종합 판정: 통과"));
    assert_eq!(home.rounds("T-0001").len(), 1, "마감은 돌려받기 앞");
}

/// Python `test_ticket_and_cross_repo_paths_load_body_from_selected_pm_home` — `--ticket` 과 다른 PM 홈 슬롯의 절대 `--paths` 를 함께 주면 본문은
/// 선택된(diff 저장소의) 소유 PM 홈 board 에서 읽는다.
#[test]
fn ticket_body_comes_from_the_selected_pm_home_with_cross_repo_paths() {
    let home = home_with_ticket("rc-cross-a", "엔진 쪽 본문\n");
    let other = ReviewFlow::new("rc-cross-b");
    let path = crate::paths::display(&other.flow.tree.join("x.py"));
    let dry = home.run(&AdditionalReviewArgs { dry_run: true, paths: Some(vec![path]), ..ticket_run("T-0001") }, vec![]);
    assert_eq!(dry.exit(), Exit::Success, "{}", dry.err);
    assert!(!dry.out.contains("엔진 쪽 본문") && dry.out.contains("### 검토 대상 티켓 본문 (T-0001)\n# T-0001"), "선택된 소유 PM 홈 board 의 본문: {}", dry.out);
}

/// Python `test_disposition_template_cli_and_pending_error_prescribe_same_command`·`test_disposition_template_rejects_confirmation_only_round`·
/// `test_list_form_block_on_a_finding_zero_round_cli_names_the_pm_block` 의 추가 리뷰어 명령 몫 — 돌려받은 반려 라운드는 PM 처분 전 남은 지적이고
/// 처분 선언은 처분 블록이 없다는 사유로 거절된다. finding 0건 통과 라운드는 처분 대상이 없다.
#[test]
fn collected_rounds_feed_the_pm_disposition_rules() {
    let home = home_with_ticket("rc-dispo", "본문\n");
    assert_eq!(home.run(&ticket_run("T-0001"), vec![answers(&review_block(&[finding("X-001")]))]).exit(), Exit::Rejected);
    let declare = home.run(&AdditionalReviewArgs { resolve_review: some("T-0001"), pm_verified: true, ..base_args() }, vec![]);
    assert_eq!(declare.exit(), Exit::Rejected);
    assert!(declare.err.starts_with("오류: 리뷰 집계 티켓 T-0001 에는 pm-verified 처분을 선언할 수 없습니다 — "), "{}", declare.err);
    let pass_only = home_with_ticket("rc-dispo-pass", "본문\n");
    assert_eq!(pass_only.run(&ticket_run("T-0001"), vec![answers(&review_block(&[]))]).exit(), Exit::Success);
    let nothing = pass_only.run(&AdditionalReviewArgs { resolve_review: some("T-0001"), pm_verified: true, ..base_args() }, vec![]);
    assert!(nothing.err.starts_with("오류: 리뷰 집계 티켓 T-0001 에는 처분할 남은 must-fix 가 없습니다"), "{}", nothing.err);
}
