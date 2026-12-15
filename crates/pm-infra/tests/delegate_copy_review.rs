//! 위임 라운드 사본의 리뷰·수정 단계 돌려받기와 놓기 시험(R4-10 이 받은 R4-08 본체 동작 시험, 설계 9장). 임시 홈은
//! `support/copy_flow.rs` 이고 고정 수열(architect → developer → code-reviewer → developer)을 따른다. 확인 명령은 시험 폴더의
//! 가짜 셸 스크립트라 Python 해석기를 띄우지 않는다.

#[path = "support/copy_flow.rs"]
mod copy_flow;
#[path = "support/fake_exec.rs"]
mod fake_exec;

use copy_flow::*;
use pm_core::delegate_rounds::TicketCopyPlan;
use pm_core::review::{PM_REVIEW_BLOCK, PM_REVIEW_VERIFY_BLOCK};
use pm_core::review_contract::pm_review_refused_line;
use pm_core::round_form::{render_round_form, ticket_round_body_is_pending};
use pm_infra::delegate_prepare::{prepare_ticket_copy, PrepareRequest};
use pm_pycompat::pyjson::dumps_str;

/// 받은 인자를 그대로 출력하는 가짜 확인 명령(`<경로> <글>` 은 `<글>` 을 출력한다).
#[cfg(unix)]
fn say_command(flow: &Flow) -> String {
    let path = flow.tmp.join("say.sh");
    if !path.exists() {
        fake_exec::write_executable(&path, "#!/bin/sh\necho \"$*\"\n");
    }
    path.display().to_string()
}

// ── 리뷰 단계 돌려받기 ─────────────────────────────────────────────────────

/// 리뷰 돌려받기의 트리 조건 — 준비 뒤 슬롯이 바뀌면(추적 파일 고침, 새 파일, 커밋) board·기록·run-dir 을 그대로 두고 거절하고,
/// `base_rev` 없는 행은 HEAD 로 대신하지 않고 거절한다. 사본 루트(무시 대상)만 바뀐 정상 리뷰는 돌려받는다(Python
/// `test_review_collect_refuses_when_slot_changed_after_prepare`(3), `test_review_collect_refuses_a_row_without_base_rev`,
/// `test_review_collect_accepts_round_file_only_change`).
#[test]
fn review_collect_follows_the_tree_condition() {
    for change in ["tracked", "untracked", "commit"] {
        let flow = Flow::pool("review-tree");
        flow.architect_done("T-0001");
        let developer = flow.prepare("T-0001", "developer").value.unwrap();
        flow.fill(&developer.path, "\n구현.\n");
        flow.collect(&developer.path).value.unwrap();
        let review = flow.prepare("T-0001", "code-reviewer").value.unwrap();
        write_review(&review.path, &[], &[]);
        let seed = std::fs::read(&review.board_path).unwrap();
        let prepared_head = flow.git(&flow.tree, &["rev-parse", "HEAD"]).trim().to_string();
        let evidence = match change {
            "tracked" => {
                std::fs::write(flow.tree.join("x.py"), "# 리뷰어가 고침\n").unwrap();
                vec!["x.py".to_string()]
            }
            "untracked" => {
                std::fs::write(flow.tree.join("probe.py"), "x = 1\n").unwrap();
                vec!["probe.py".to_string()]
            }
            _ => {
                std::fs::write(flow.tree.join("x.py"), "again\n").unwrap();
                flow.git(&flow.tree, &["commit", "-qam", "after prepare"]);
                vec![prepared_head.clone(), flow.git(&flow.tree, &["rev-parse", "HEAD"]).trim().to_string()]
            }
        };
        let refused = refusal(flow.collect(&review.path).value);
        assert!(refused.contains("준비 뒤 슬롯이 바뀌었습니다"), "{change}: {refused}");
        for item in &evidence {
            assert!(refused.contains(item.as_str()), "{change}: {item} 없음: {refused}");
        }
        assert_eq!(std::fs::read(&review.board_path).unwrap(), seed, "{change}");
        assert!(review.run_dir.is_dir(), "{change}");
        assert_eq!(row_text(flow.records().last().unwrap(), "collected_at"), "null", "{change}");
    }

    let flow = Flow::pool("review-ignored");
    flow.architect_done("T-0001");
    let developer = flow.prepare("T-0001", "developer").value.unwrap();
    flow.fill(&developer.path, "\n구현.\n");
    flow.collect(&developer.path).value.unwrap();
    let review = flow.prepare("T-0001", "code-reviewer").value.unwrap();
    write_review(&review.path, &[], &[]);
    let scratch = flow.tree.join(".project_manager/.local/tmp/review-probe.txt");
    std::fs::create_dir_all(scratch.parent().unwrap()).unwrap();
    std::fs::write(&scratch, "ignore 대상 산출\n").unwrap();
    assert!(flow.collect(&review.path).value.unwrap().changed);
    assert!(std::fs::read_to_string(&review.board_path).unwrap().contains(PM_REVIEW_BLOCK));

    let flow = Flow::pool("review-no-base");
    flow.architect_done("T-0001");
    let developer = flow.prepare("T-0001", "developer").value.unwrap();
    flow.fill(&developer.path, "\n구현.\n");
    flow.collect(&developer.path).value.unwrap();
    let review = flow.prepare("T-0001", "code-reviewer").value.unwrap();
    let base_rev = row_text(flow.records().last().unwrap(), "base_rev");
    assert!(!base_rev.is_empty());
    let text = std::fs::read_to_string(flow.record_file()).unwrap();
    let stripped = text.replace(&format!("\"base_rev\":\"{base_rev}\","), "").replace(&format!(",\"base_rev\":\"{base_rev}\""), "");
    assert_ne!(stripped, text, "기록 행에서 base_rev 를 빼지 못했다");
    std::fs::write(flow.record_file(), stripped).unwrap();
    write_review(&review.path, &[], &[]);
    let seed = std::fs::read(&review.board_path).unwrap();
    let refused = refusal(flow.collect(&review.path).value);
    assert!(refused.contains("base_rev 가 없습니다") && refused.contains("ticket abandon") && refused.contains("--reopen-ordinal 3"), "{refused}");
    assert_eq!(std::fs::read(&review.board_path).unwrap(), seed);
    assert!(review.path.is_file());
}

/// 손대지 않은 리뷰 사본은 준비와 돌려받기 사이에 빈 양식의 입력(앞 라운드 글)이 바뀌어도 산출 없음이다 — 판정 기준은 준비가
/// 쓴 board 라운드 바이트다(Python `test_parallel_reviewer_rounds_keep_the_untouched_seed_unharvested` 를 바꿔 옮김: 같은 역할
/// 두 라운드를 함께 여는 길은 고정 수열에 없어, 다시 그리면 달라질 입력을 앞 라운드 글로 바꾼다).
#[test]
fn untouched_review_copy_stays_unharvested_when_the_inputs_change() {
    let flow = Flow::pool("untouched-review");
    flow.architect_done("T-0001");
    let developer = flow.prepare("T-0001", "developer").value.unwrap();
    flow.fill(&developer.path, "\n구현.\n");
    flow.collect(&developer.path).value.unwrap();
    let review = flow.prepare("T-0001", "code-reviewer").value.unwrap();
    let untouched = std::fs::read(&review.path).unwrap();
    let board_seed = std::fs::read(&review.board_path).unwrap();
    let earlier = flow.rounds_dir("T-0001").join("02-developer.md");
    let mut text = std::fs::read_to_string(&earlier).unwrap();
    text.push_str("\n- F-009 은 다음 리뷰가 볼 자리다\n");
    std::fs::write(&earlier, text).unwrap();
    let log = flow.board_log();
    let called = flow.collect(&review.path);
    assert!(!called.value.unwrap().changed);
    assert!(called.err.contains("산출 없음"), "{}", called.err);
    assert_eq!(std::fs::read(&review.path).unwrap(), untouched);
    assert_eq!(std::fs::read(&review.board_path).unwrap(), board_seed);
    assert!(review.run_dir.exists());
    assert_eq!(flow.board_log(), log);
}

// ── 판정 전 준비 거절 ────────────────────────────────────────────────────

/// PM 판정이 없거나(pending) 결정이 필요한(decision-required) 리뷰 뒤 developer 준비는 거절이고 board 라운드도 기록 행도 남지
/// 않는다. 안내는 실제 티켓과 미판정 순번을 싣는다(Python `test_prepare_refuses_a_developer_round_until_the_pm_judgment_is_written`(2),
/// `test_pending_prepare_guidance_names_the_real_ordinal_and_channel` 의 준비 몫).
#[cfg(unix)]
#[test]
fn prepare_developer_refuses_until_the_pm_judgment_is_written() {
    for code in ["pending", "decision-required"] {
        let flow = Flow::pool("judgment");
        let say = say_command(&flow);
        reviewed(&flow, &[Find::new("F-001", &format!("{say} Python"), "Python")]);
        if code == "decision-required" {
            dispose(&flow, 3, &[("F-001", "decision-required", "", "[[ADR-0001]] 개정 선행")]);
        }
        let names = flow.round_names("T-0001");
        let rows = flow.records().len();
        let refused = refusal(flow.prepare("T-0001", "developer").value);
        assert!(refused.contains("빈 양식을 만들 수 없습니다") && refused.contains(&format!("[{code}]")), "{code}: {refused}");
        if code == "pending" {
            assert!(refused.contains("disposition-template") && refused.contains("--ticket T-0001") && refused.contains("--ordinal 3"), "{refused}");
            assert!(refused.contains("--reviewer-role code-reviewer"), "{refused}");
        } else {
            assert!(refused.contains("현재 티켓을 정지") && refused.contains("사용자 결정"), "{refused}");
        }
        assert!(!refused.contains("<T-NNNN>") && !refused.contains("재설계"), "{refused}");
        assert_eq!(flow.round_names("T-0001"), names);
        assert_eq!(flow.records().len(), rows);
    }
}

// ── 수정 단계 돌려받기 ───────────────────────────────────────────────────

/// 이번 라운드가 선언한 기계 확인 행은 돌려받기가 실제로 돌리고, 관측이 기대와 다르면 관측값을 실은 거절이다(board 그대로). 기대값을
/// 실측으로 고친 사본은 같은 경로로 돌려받고, 행을 전부 채운 수정 라운드는 판정면에 남는 것이 없다(Python
/// `test_collect_runs_the_declared_command_and_refuses_a_stale_expected_value`, `test_filled_fix_round_after_a_gap_report_stays_green` 을
/// 바꿔 옮김: 빈틈 보고 라운드 뒤 다음 수정 라운드는 고정 수열에 없어 수정 라운드 하나로 본다).
#[cfg(unix)]
#[test]
fn fix_collect_runs_the_declared_command_and_refuses_a_stale_expected_value() {
    let flow = Flow::pool("verify-stale");
    let say = say_command(&flow);
    let fix = fix_round(&flow, &[Find::new("F-001", &format!("{say} Python"), "Python"), Find::new("F-002", &format!("{say} Python"), "Python")]);
    let reserved = std::fs::read(&fix.board_path).unwrap();
    let stale = [verify_row("F-001", true, &format!("{say} 1 skipped"), "1 passed", ""), verify_row("F-002", true, &format!("{say} 2 passed"), "2 passed", "")];
    write_verify(&fix.path, &stale);
    let refused = refusal(flow.collect(&fix.path).value);
    assert!(refused.contains("관측이 기대와 다릅니다") && refused.contains("F-001"), "{refused}");
    assert!(refused.contains("rc=0") && refused.contains("1 skipped"), "{refused}");
    assert_eq!(std::fs::read(&fix.board_path).unwrap(), reserved);
    assert!(fix.run_dir.exists());
    write_verify(&fix.path, &[verify_row("F-001", true, &format!("{say} 1 skipped"), "1 skipped", ""), stale[1].clone()]);
    assert!(flow.collect(&fix.path).value.unwrap().changed);
    let template = template(&flow);
    assert_eq!(sources(&template), [4, 4]);
    assert!(template.missing.is_empty() && template.gap.is_empty() && template.stale.is_empty());
}

/// 수락한 지적은 설계 변경이어도 리뷰어 계약 명령을 돌리고, 이번 라운드의 기계 확인 행이 기대와 다르면 거절이다(Python
/// `test_collect_runs_every_accepted_reviewer_contract_including_design_change`).
#[cfg(unix)]
#[test]
fn fix_collect_runs_every_accepted_contract_including_design_change() {
    let flow = Flow::pool("design-change");
    let say = say_command(&flow);
    let marker = flow.tmp.join("design-contract-ran");
    let contract = flow.tmp.join("design.sh");
    fake_exec::write_executable(&contract, &format!("#!/bin/sh\ntouch '{}'\necho Python\n", marker.display()));
    let mut design = Find::new("F-002", &contract.display().to_string(), "Python");
    design.design_change = true;
    let fix = fix_round(&flow, &[Find::new("F-001", &format!("{say} Python"), "Python"), design]);
    let reserved = std::fs::read(&fix.board_path).unwrap();
    write_verify(
        &fix.path,
        &[verify_row("F-001", false, "", "사람 판단 필요", "design-judgment"), verify_row("F-002", true, &format!("{say} 설계 변경은 돌지 않는다"), "2 passed", "")],
    );
    let refused = refusal(flow.collect(&fix.path).value);
    assert!(refused.contains("verify F-002") && refused.contains("관측이 기대와 다릅니다"), "{refused}");
    assert!(marker.exists(), "설계 변경 지적의 계약 명령을 돌리지 않았다");
    assert_eq!(std::fs::read(&fix.board_path).unwrap(), reserved);
    assert!(fix.run_dir.exists());
}

/// PM 몫 지적(판정 범위 `pm-owned:` 와 verify `pm-owned` 선언이 함께 있음)은 개발자 계약 명령을 돌리지 않고 돌려받는다. 한쪽만
/// 있으면 거절이다(Python `test_pm_owned_absolute_audit_contract_skips_developer_target_and_command`(바꿔 옮김: 명령이 돌았는지를
/// 함수 바꿔 끼우기 대신 표시 파일로 본다), `test_pm_owned_scope_and_false_verify_must_match_loudly`(2)).
#[cfg(unix)]
#[test]
fn pm_owned_findings_skip_the_contract_and_must_match_both_sides() {
    let cases = [("pm-owned: ADR·문서·local 기록", "pm-owned", true), ("F-003 developer 범위", "pm-owned", false), ("pm-owned: ADR·문서·local 기록", "design-judgment", false)];
    for (scope, reason, passes) in cases {
        let flow = Flow::pool("pm-owned");
        let marker = flow.tmp.join("pm-owned-ran");
        let contract = flow.tmp.join("audit.sh");
        fake_exec::write_executable(&contract, &format!("#!/bin/sh\ntouch '{}'\necho 0\n", marker.display()));
        let mut find = Find::new("F-003", &contract.display().to_string(), "0");
        find.location = "/srv/pm-home/.project_manager/.local/review_rounds.json";
        find.test = "adopter PM 홈의 두 current 기록을 종결 감사해 legacy resolution 합계 0을 기록한다";
        reviewed(&flow, &[find]);
        dispose(&flow, 3, &[("F-003", "accepted", scope, "")]);
        let fix = flow.prepare("T-0001", "developer").value.unwrap();
        write_verify(&fix.path, &[verify_row("F-003", false, "", "legacy resolution 합계 0을 PM이 기록한다", reason)]);
        let called = flow.collect(&fix.path).value;
        if passes {
            assert!(called.unwrap().changed, "{scope} {reason}");
            assert!(!marker.exists(), "PM 몫 지적의 계약 명령을 돌렸다");
        } else {
            let refused = refusal(called);
            assert!(refused.contains("PM-owned"), "{scope} {reason}: {refused}");
        }
    }
}

/// 판정 뒤 수정 빈 양식은 열린 accepted 전건을 리뷰 계약의 명령·기대값 그대로 싣고, 그 행을 채워 돌려받으면 태만이 없다. 다음 수정
/// 빈 양식은 최신 선언 값을 싣되 `machine_verifiable` 은 자리표시라 여전히 빈 양식이다(Python
/// `test_prepare_after_the_judgment_prefills_every_open_accepted_row` 를 바꿔 옮김: 둘째 수정 라운드는 고정 수열에 없어 같은 그리기
/// 함수로 그린다).
#[cfg(unix)]
#[test]
fn fix_form_prefills_every_open_accepted_row() {
    let flow = Flow::pool("prefill");
    let say = say_command(&flow);
    let command = format!("{say} Python");
    let fix = fix_round(&flow, &[Find::new("F-001", &command, "Python"), Find::new("F-002", &command, "Python")]);
    let seed = std::fs::read_to_string(&fix.path).unwrap();
    let block = seed.split(&format!("```{PM_REVIEW_VERIFY_BLOCK}")).nth(1).unwrap().replace(' ', "");
    let quoted = dumps_str(&command).replace(' ', "");
    assert_eq!(block.matches(&format!("\"command\":{quoted},\"expected\":\"Python\"")).count(), 2, "{block}");
    assert!(block.find("\"id\":\"F-001\"") < block.find("\"id\":\"F-002\""));
    let rows: Vec<String> = ["F-001", "F-002"]
        .iter()
        .map(|id| format!("{{\"id\":\"{id}\",\"machine_verifiable\":true,\"command\":{},\"expected\":\"Python\",\"before\":\"{id} 재현 실패\",\"reason\":\"\"}}", dumps_str(&command)))
        .collect();
    write_verify(&fix.path, &rows);
    assert!(flow.collect(&fix.path).value.unwrap().changed);
    assert!(template(&flow).missing.is_empty());

    let spec = std::fs::read_to_string(flow.board.join("tickets/open/T-0001-t.md")).unwrap();
    let Ok(rounds) = pm_infra::stores::load_rounds(&flow.board.join("tickets"), "T-0001") else { panic!("라운드 읽기 실패") };
    let next = render_round_form("developer", &spec, "2026-12-15", pm_core::round_rules::previous_round_of_role(&rounds, "developer"), &rounds, None).unwrap().text;
    let block = next.split(&format!("```{PM_REVIEW_VERIFY_BLOCK}")).nth(1).unwrap().replace(' ', "");
    for id in ["F-001", "F-002"] {
        assert!(block.contains(&format!("\"id\":\"{id}\",\"machine_verifiable\":{MACHINE_PLACEHOLDER}")), "{block}");
        assert!(block.contains(&format!("\"before\":\"{id}재현실패\"")), "{block}");
    }
    let body = next.split_once("\n\n").unwrap().1;
    assert!(ticket_round_body_is_pending("developer", body).unwrap());
    assert!(!ticket_round_body_is_pending("developer", &body.replacen(MACHINE_PLACEHOLDER, "true", 1)).unwrap());
}

/// 설계 계약 명령의 기대값 안 개수는 크기를 보지 않는다 — 받은 지적이 시험을 더해 개수만 달라진 마지막 수정 라운드와 리뷰 계약의
/// 개수만 틀린 라운드는 돌려받는다. 계약 시험이 실패하면 개수와 무관하게 거절이고 board·run-dir 은 그대로다(Python
/// `test_t1086_final_fix_collects_when_an_accepted_finding_adds_a_test`, `test_t1086_final_fix_collects_when_a_reviewer_count_is_off`,
/// `test_t1086_final_fix_still_stops_when_the_contract_test_fails`(바꿔 옮김: 끝 단계 거부는 PM 결정으로 없고 같은 거절 글이다),
/// `test_t0981_existing_test_does_not_skip_architect_commands`(수정 라운드도 설계 계약 명령을 돌린다)).
#[cfg(unix)]
#[test]
fn fix_collect_reads_counts_loosely_and_still_runs_the_architect_contract() {
    // (수정 뒤 설계 계약 시험 출력, 종료 코드, 리뷰 계약 명령의 따로 된 출력(없으면 설계 계약과 같은 명령), 리뷰 계약 기대값, 돌려받는가)
    let cases = [
        ("4 passed, 3 skipped", 0, None, "4 passed, 3 skipped", true),
        ("3 passed, 3 skipped", 0, Some("2 passed, 6 deselected"), "1 passed", true),
        ("3 passed, 1 failed", 1, None, "4 passed, 3 skipped", false),
    ];
    for (output, code, items_output, reviewer_expected, passes) in cases {
        let flow = Flow::pool("counts");
        let counts = flow.tmp.join("counts.sh");
        let out_file = flow.tmp.join("counts.txt");
        let rc_file = flow.tmp.join("rc.txt");
        std::fs::write(&out_file, "3 passed, 3 skipped\n").unwrap();
        std::fs::write(&rc_file, "0\n").unwrap();
        fake_exec::write_executable(&counts, &format!("#!/bin/sh\ncat '{}'\nexit $(cat '{}')\n", out_file.display(), rc_file.display()));
        let command = counts.display().to_string();
        let items = flow.tmp.join("items.sh");
        let items_file = flow.tmp.join("items.txt");
        fake_exec::write_executable(&items, &format!("#!/bin/sh\ncat '{}'\n", items_file.display()));
        let reviewer_command = if items_output.is_some() { items.display().to_string() } else { command.clone() };
        let architect = flow.prepare("T-0001", "architect").value.unwrap();
        let seed = std::fs::read_to_string(&architect.path).unwrap();
        let contract = format!(
            "```pm-architect-tests-v1\n{{\"version\":1,\"tests\":[{{\"id\":\"AT-001\",\"target\":\"tests/test_feature.py\",\"command\":{},\"expected\":\"3 passed, 3 skipped\",\"negative\":\"명령이 실패하면 거부\"}}]}}\n```\n",
            dumps_str(&command)
        );
        let start = seed.find("```pm-architect-tests-v1").unwrap();
        let end = seed[start + 3..].find("```\n").unwrap() + start + 3 + 4;
        std::fs::write(&architect.path, format!("{}{contract}{}", &seed[..start], &seed[end..])).unwrap();
        flow.collect(&architect.path).value.unwrap();
        let developer = flow.prepare("T-0001", "developer").value.unwrap();
        flow.fill(&developer.path, "\n구현.\n");
        flow.collect(&developer.path).value.unwrap();
        let review = flow.prepare("T-0001", "code-reviewer").value.unwrap();
        write_review(&review.path, &[Find::new("F-001", &reviewer_command, reviewer_expected)], &[]);
        std::fs::write(&out_file, format!("{output}\n")).unwrap();
        std::fs::write(&items_file, format!("{}\n", items_output.unwrap_or(""))).unwrap();
        std::fs::write(&rc_file, format!("{code}\n")).unwrap();
        flow.collect(&review.path).value.unwrap();
        dispose(&flow, 3, &[("F-001", "accepted", "F-001 범위", "")]);
        let fix = flow.prepare("T-0001", "developer").value.unwrap();
        write_verify(&fix.path, &[verify_row("F-001", true, &reviewer_command, reviewer_expected, "")]);
        let reserved = std::fs::read(&fix.board_path).unwrap();
        let called = flow.collect(&fix.path).value;
        if passes {
            assert!(called.unwrap().changed, "{output}");
        } else {
            let refused = refusal(called);
            assert!(refused.contains("architect 필수 테스트 AT-001 green이 아닙니다") && refused.contains("rc=1"), "{refused}");
            assert_eq!(std::fs::read(&fix.board_path).unwrap(), reserved);
            assert!(fix.run_dir.exists());
        }
    }
}

/// 리뷰 계약이 고치지 않는 기존 시험(`existing:`)을 대면 그 파일을 고치지 않아도 명령 결과만으로 돌려받고, 명령이 실패하거나 기대값이
/// 없으면 거절이다. 트리 밖 기존 시험은 존재 확인 없이 명령만 본다(Python `test_t0981_existing_test_runs_without_changing_the_test_file`,
/// `test_t0981_existing_test_must_return_the_expected_result`(2), `test_t0981_existing_test_outside_the_tree_runs_only_the_command` 의
/// 명령 몫. 변경 diff 조건은 PM 결정으로 없다).
#[cfg(unix)]
#[test]
fn fix_collect_runs_an_existing_reviewer_test_without_a_diff() {
    // (계약 test 칸, 명령 출력, 종료 코드, 기대값, 돌려받는가)
    let cases = [
        ("existing: tests/test_existing.py::test_existing 기존 1건", "1 passed", 0, "1 passed", true),
        ("existing: tests/test_existing.py", "1 failed", 1, "1 passed", false),
        ("existing: tests/test_existing.py", "1 passed", 0, "1 failed", false),
        ("existing: /opt/hil/test_wrong.py 장비 시험", "1 passed", 0, "1 passed", true),
    ];
    for (test, output, code, expected, passes) in cases {
        let flow = Flow::pool("existing-reviewer");
        std::fs::create_dir_all(flow.tree.join("tests")).unwrap();
        std::fs::write(flow.tree.join("tests/test_existing.py"), "def test_existing():\n    assert True\n").unwrap();
        flow.git(&flow.tree, &["add", "-A"]);
        flow.git(&flow.tree, &["commit", "-qm", "existing"]);
        let runs = flow.tmp.join("runs");
        let probe = flow.tmp.join("probe.sh");
        fake_exec::write_executable(&probe, &format!("#!/bin/sh\necho run >> '{}'\necho '{output}'\nexit {code}\n", runs.display()));
        let mut find = Find::new("F-003", &probe.display().to_string(), expected);
        find.test = test;
        let fix = fix_round(&flow, &[find]);
        let before = std::fs::read(flow.tree.join("tests/test_existing.py")).unwrap();
        let _ = std::fs::remove_file(&runs);
        write_verify(&fix.path, &[verify_row("F-003", false, "", "사람 판단 필요", "design-judgment")]);
        let called = flow.collect(&fix.path).value;
        let ran = std::fs::read_to_string(&runs).unwrap_or_default().lines().count();
        assert_eq!(ran, 1, "{test}: 명령 실행 수");
        assert_eq!(std::fs::read(flow.tree.join("tests/test_existing.py")).unwrap(), before);
        if passes {
            assert!(called.unwrap().changed, "{test}");
        } else {
            let refused = refusal(called);
            assert!(refused.contains("reviewer 추가 회귀 F-003 green이 아닙니다"), "{test}: {refused}");
        }
    }
}

// ── 놓기의 대체 선언 ─────────────────────────────────────────────────────

/// architect 사본(순번 1)을 준비하고 board 에 순번 2 를 손으로 둬 중간 순번으로 만든다. `owner_pid` 를 주면 그 값으로 준비한다.
fn middle_architect(flow: &Flow, owner_pid: Option<u32>) -> TicketCopyPlan {
    let plan = flow
        .call(None, |ctx| {
            let cwd = flow.cwd(ctx)?;
            prepare_ticket_copy(ctx, "T-0001", &PrepareRequest { role: "architect", cwd: &cwd, owner_pid, reopen_ordinal: None })
        })
        .value
        .unwrap();
    std::fs::write(flow.rounds_dir("T-0001").join("02-developer.md"), "## 구현 보충 (developer · 2026-01-01)\n\n산출\n").unwrap();
    plan
}

/// 대체 선언을 줘도 종료 증거가 없거나 소유 pid 가 살아 있으면 명시 확인 없이는 거절이고, 거절된 호출은 대체 확인 글을 남기지
/// 않는다. 명시 확인을 주면 진행한다(Python `test_superseded_by_without_evidence_still_requires_assume_dead`,
/// `test_superseded_by_does_not_override_a_live_owner_pid`, `test_loud_does_not_print_when_the_liveness_check_still_rejects`).
#[test]
fn superseded_abandon_still_needs_the_liveness_check() {
    for owner in [None, Some(std::process::id())] {
        let flow = Flow::pool("supersede-live");
        let plan = middle_architect(&flow, owner);
        flow.fill(&plan.path, "\n늦게 쓴 산출.\n");
        let before = flow.state();
        let board = std::fs::read(&plan.board_path).unwrap();
        let called = flow.abandon(&plan.path, false, Some(2), None);
        let refused = refusal(called.value);
        if owner.is_none() {
            assert!(refused.contains("종료 증거가 없습니다") && refused.contains("--assume-dead"), "{refused}");
        } else {
            assert!(refused.contains("실행 중이라 포기하지 않습니다"), "{refused}");
        }
        assert!(!called.err.contains("대체-확인"), "{}", called.err);
        assert_eq!(flow.state(), before);
        assert_eq!(std::fs::read(&plan.board_path).unwrap(), board);
        assert!(flow.records().last().unwrap().get("abandoned_at").is_none());
        assert!(flow.abandon(&plan.path, true, Some(2), None).value.unwrap().converged);
    }
}

/// 중간 순번 놓기는 보존한 빈 양식에 엔진 표시 한 줄만 붙이고(그 앞 바이트는 빈 양식 그대로) board 동기 커밋을 만든다. 표시가 붙은
/// 라운드는 빈 양식으로 남지 않는다(Python `test_middle_ordinal_abandon_marks_the_preserved_seed_out_of_the_surfaces`).
#[test]
fn middle_ordinal_abandon_marks_the_preserved_seed() {
    let flow = Flow::pool("middle-mark");
    let plan = middle_architect(&flow, None);
    let form = std::fs::read(&plan.board_path).unwrap();
    let result = flow.abandon(&plan.path, true, None, None).value.unwrap();
    assert!(result.changed && result.converged && !result.board_removed && result.run_dir_removed, "{result:?}");
    let marker = pm_review_refused_line("architect");
    assert_eq!(std::fs::read(&plan.board_path).unwrap(), [form, format!("{marker}\n").into_bytes()].concat());
    assert_eq!(flow.board_log()[0], "ticket-abandon T-0001 architect");
    let Ok(rounds) = pm_infra::stores::load_rounds(&flow.board.join("tickets"), "T-0001") else { panic!("라운드 읽기 실패") };
    assert_eq!(rounds.iter().map(|item| (item.ordinal, item.pending)).collect::<Vec<_>>(), [(1, false), (2, false)]);
    assert!(uncollected(&flow).is_empty());
}

/// 산출이 있는 사본은 선언 없이 놓지 않고, 대체 선언으로 놓으면 board 빈 양식을 보존해 표시 한 줄만 붙이고 run-dir 을 지우며 대체
/// 확인 글을 낸다. 돌려받지 않은 목록에서 값으로 사라진다(Python `test_superseded_round_closes_the_real_deadlock_shape` 를 바꿔 옮김:
/// 같은 역할 두 라운드의 ID 충돌 몫은 고정 수열에 없어 손으로 둔 뒤 순번을 대체본으로 댄다).
#[test]
fn superseded_abandon_closes_a_round_with_output() {
    let flow = Flow::pool("supersede");
    let plan = middle_architect(&flow, None);
    let seed = std::fs::read(&plan.board_path).unwrap();
    flow.fill(&plan.path, "\n버려진 산출.\n");
    assert!(refusal(flow.abandon(&plan.path, true, None, None).value).starts_with("산출이 있어 포기할 수 없습니다"));
    assert_eq!(uncollected(&flow), [plan.path.display().to_string()]);
    let called = flow.abandon(&plan.path, true, Some(2), None);
    let result = called.value.unwrap();
    assert!(result.changed && result.converged && !result.board_removed && result.run_dir_removed, "{result:?}");
    let marker = pm_review_refused_line("architect");
    assert_eq!(std::fs::read(&plan.board_path).unwrap(), [seed, format!("{marker}\n").into_bytes()].concat());
    assert_eq!(flow.board_log()[0], "ticket-abandon T-0001 architect");
    assert!(called.err.contains("대체-확인") && called.err.contains("ordinal=2"), "{}", called.err);
    assert!(!plan.run_dir.exists());
    assert!(uncollected(&flow).is_empty());
    assert_eq!(row_text(flow.records().last().unwrap(), "superseded_by_ordinal"), "2");
}
