//! complete 시험 — Python `test_board_complete_check.py`(56)와 `test_board_git_sync.py` 의
//! `complete_best_effort_offline_still_completes`(1)를 옮겼다.
//!
//! Python 시험 다수는 완료 조건 확인 함수(`_complete_check`)를 직접 부른다. 여기서는 같은 본문의 claimed 티켓에 실제
//! `pm board complete` 를 돌려 거절 목록(`  ✗ …` 줄)을 읽는다. 목록이 비면 종료 코드 0 과 done/ 이동을, 아니면 종료 코드 1 과
//! claimed/ 잔류를 함께 단언한다. Python 이 board git 동기 호출 수(`sync_calls`)를 세는 시험은 board git 홈에서 커밋 수로 본다.

use crate::common;

use common::{git, Home, Run};
use pm_core::completion_rules::{dod_open_items, dod_section_texts};
use std::path::PathBuf;

const WARNING_FRAGMENTS: [&str; 2] = ["does not mention", "affected module row"];
const SESSION: (&str, &str) = ("PM_SESSION_NAME", "t_1");
const PROBLEM_MARK: &str = "  ✗ ";

fn ticket_frontmatter(tid: &str, status: &str) -> String {
    format!(
        "---\nid: {tid}\ntitle: 픽스처\nstatus: {status}\ncreated: '2026-08-08'\ncreated_by: t/t_1\nclaimed_by: t/t_1\nclaimed_at: '2026-08-08T00:00:00+00:00'\ncompleted_at: null\ndepends_on: []\nblocks: []\ntouches: []\nestimate: small\ndesign: done\ntags: []\n---\n\n## 설계\n- **경계 실측**: 완료 통과 조건 픽스처\n- **불변식**: 이 파일의 기준 밖\n- **표면 상한**: 픽스처 1건\n- **테스트 전략**: 정상·실패 경로\n\n"
    )
}

fn dod_body_in(items: &[&str], section: &str) -> String {
    format!(
        "# T-0596 — 통과 조건 픽스처\n\n## 목표\n통과 조건 판정 입력.\n\n{section}\n{}\n\n## 참고\n- 없음\n\n## 메모\n",
        items.join("\n")
    )
}

fn dod_body(items: &[&str]) -> String {
    dod_body_in(items, "## 완료 조건 (Definition of Done)")
}

/// `live_board` — 인라인 홈, 사용자 `t`, 세션 `t_1`.
fn live_board() -> Home {
    Home::inline("complete", Some("t"))
}

fn seed_ticket(h: &Home, tid: &str, body: &str, status: &str) -> PathBuf {
    let path = h.tickets().join(status).join(format!("{tid}-픽스처.md"));
    std::fs::write(&path, format!("{}{body}", ticket_frontmatter(tid, status))).unwrap();
    path
}

fn complete(h: &Home, tid: &str, extra: &[&str]) -> Run {
    let mut argv = vec!["complete", tid, "--tests-pass", "--allow-missing-log"];
    argv.extend_from_slice(extra);
    h.pm_env(&argv, &[SESSION])
}

/// 거절 목록 — `cannot complete … sync check failed —` 머리 줄 뒤의 `  ✗ ` 줄들. 사유 글에 든 줄바꿈 뒤 줄은 그 사유에 붙인다.
fn problems_of(run: &Run) -> Vec<String> {
    let mut problems: Vec<String> = Vec::new();
    let mut listing = false;
    for line in run.err.lines() {
        if line.contains("sync check failed —") {
            listing = true;
        } else if let Some(problem) = line.strip_prefix(PROBLEM_MARK).filter(|_| listing) {
            problems.push(problem.to_string());
        } else if let Some(last) = problems.last_mut() {
            last.push('\n');
            last.push_str(line);
        }
    }
    problems
}

/// 완료 조건 확인 하나 — 본문의 claimed 티켓에 complete 를 돌려 거절 목록을 돌려준다. 목록과 종료 코드·이동이 맞는지 함께 본다.
fn check_with(h: &Home, tid: &str, body: &str, extra: &[&str]) -> (Vec<String>, Run) {
    let path = seed_ticket(h, tid, body, "claimed");
    let run = complete(h, tid, extra);
    let problems = problems_of(&run);
    if problems.is_empty() {
        assert_eq!(run.code, 0, "{run:?}");
        assert!(!path.exists() && h.find(tid, "done").is_some(), "통과인데 done/ 으로 안 옮겨짐");
    } else {
        assert_eq!(run.code, 1, "{run:?}");
        assert!(run.err.contains(&format!("cannot complete {tid}: sync check failed")), "{}", run.err);
        assert!(path.exists() && h.find(tid, "done").is_none(), "차단인데 옮겨짐");
    }
    (problems, run)
}

fn check(tid: &str, body: &str) -> Vec<String> {
    check_with(&live_board(), tid, body, &[]).0
}

fn has(problems: &[String], parts: &[&str]) -> bool {
    problems.iter().any(|problem| parts.iter().all(|part| problem.contains(part)))
}

// ── 리뷰 라운드 (T-0786) ─────────────────────────────────────────────────

fn reviewer_round_text(finding: &str) -> String {
    let payload = format!(
        r#"{{"version":3,"findings":[{{"id":"{finding}","class":"implementation-defect","severity":"must-fix","authority":"[[T-0786]]","evidence":"probe","recommendation":"fix","fix_contract":{{"location":"src/example.py:1","failure":"probe","design":"fix","test":"regression","command":"python3 --version","expected":"Python"}},"design_change":false}}],"confirmations":[]}}"#
    );
    format!("## 리뷰 (code-reviewer · 2026-08-21)\n\n## must-fix\n- {finding}\n\n## 판정\n판정: 반려\n\n```pm-review-v1\n{payload}\n```\n")
}

fn developer_round_text(finding: &str) -> String {
    let payload = format!(
        r#"{{"version":1,"verifications":[{{"id":"{finding}","machine_verifiable":true,"command":"echo hi","expected":"hi","before":"bye","reason":""}}]}}"#
    );
    format!("## 구현 보충 (developer · 2026-08-21)\n\n## 변경 파일\n- x\n\n```pm-review-verify-v1\n{payload}\n```\n")
}

fn pm_body(finding: &str, machine_confirmed: bool) -> String {
    let disposition = format!(
        r#"{{"version":1,"reviewer_ordinal":1,"dispositions":[{{"id":"{finding}","decision":"accepted","reason":"PM 수락","scope":"{finding} 범위","prerequisite":""}}]}}"#
    );
    let mut body = format!("```pm-review-disposition-v1\n{disposition}\n```\n");
    if machine_confirmed {
        let confirmation = format!(
            r#"{{"version":1,"round":2,"confirmations":[{{"id":"{finding}","status":"resolved","command":"echo hi","observed":"hi"}}]}}"#
        );
        body.push_str(&format!("```pm-review-confirmation-v1\n{confirmation}\n```\n"));
    }
    body
}

fn passed_review_round_text() -> String {
    "## 리뷰 (code-reviewer · 2026-08-21)\n\n## must-fix\n- 없음\n\n## 판정\n판정: 통과\n\n```pm-review-v1\n{\"version\":3,\"findings\":[],\"confirmations\":[]}\n```\n".to_string()
}

fn write_round(h: &Home, tid: &str, name: &str, text: &str) -> PathBuf {
    let path = h.tickets().join("rounds").join(tid).join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();
    path
}

/// `_write_ticket_with_rounds` — 소유자 없는 claimed 명세와 라운드 파일들.
fn ticket_with_rounds(h: &Home, tid: &str, spec_body: &str, rounds: &[(u32, &str, String)]) -> PathBuf {
    let path = h.tickets().join("claimed").join(format!("{tid}-check.md"));
    std::fs::write(
        &path,
        format!("---\nid: {tid}\ntitle: pm-verified 통과 조건 픽스처\nstatus: claimed\ncreated: '2026-08-21'\ncreated_by: test\n---\n# {tid}\n\n## 목표\n통과 조건 픽스처.\n\n## 완료 조건 (Definition of Done)\n- [x] 픽스처\n\n{spec_body}"),
    )
    .unwrap();
    for (ordinal, role, text) in rounds {
        write_round(h, tid, &format!("{ordinal:02}-{role}.md"), text);
    }
    path
}

fn review_problems(h: &Home, tid: &str) -> Vec<String> {
    let run = complete(h, tid, &[]);
    let problems = problems_of(&run);
    assert_eq!(run.code, if problems.is_empty() { 0 } else { 1 }, "{run:?}");
    problems
}

#[test]
fn pm_verified_completion_check_opens_only_with_machine_confirmation_evidence() {
    let h = live_board();
    ticket_with_rounds(&h, "T-PVF-201", &pm_body("F-001", true), &[(1, "code-reviewer", reviewer_round_text("F-001")), (2, "developer", developer_round_text("F-001"))]);
    assert!(review_problems(&h, "T-PVF-201").is_empty());
    assert!(h.find("T-PVF-201", "done").is_some());
    assert!(!h.pm_dir().join(".local/internal_review_rounds.json").exists());
}

#[test]
fn pm_verified_completion_check_rejects_when_accepted_finding_still_pending() {
    let h = live_board();
    ticket_with_rounds(&h, "T-PVF-202", &pm_body("F-001", false), &[(1, "code-reviewer", reviewer_round_text("F-001")), (2, "developer", developer_round_text("F-001"))]);
    let problems = review_problems(&h, "T-PVF-202");
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("code-reviewer 리뷰 라운드 01"));
    assert!(problems[0].contains("accepted 남은 지적") && problems[0].contains("F-001"));
}

#[test]
fn review_round_must_fix_blocks_completion_without_internal_records() {
    let h = live_board();
    ticket_with_rounds(&h, "T-RVW-301", "", &[(1, "code-reviewer", reviewer_round_text("F-001"))]);
    let problems = review_problems(&h, "T-RVW-301");
    let review: Vec<&String> = problems.iter().filter(|item| item.contains("code-reviewer 리뷰 라운드")).collect();
    assert_eq!(review.len(), 1, "{problems:?}");
    assert!(review[0].contains("must-fix 1건") && review[0].contains("01"));
    ticket_with_rounds(&h, "T-RVW-302", "", &[(1, "code-reviewer", passed_review_round_text())]);
    assert!(!review_problems(&h, "T-RVW-302").iter().any(|item| item.contains("code-reviewer")));
    assert!(!h.pm_dir().join(".local/internal_review_rounds.json").exists());
}

#[test]
fn review_round_unknown_verdict_blocks_completion() {
    let h = live_board();
    ticket_with_rounds(&h, "T-RVW-303", "", &[(1, "code-reviewer", "## 리뷰 (code-reviewer · 2026-08-21)\n\n판정 없이 끝난 산출.\n".into())]);
    let problems = review_problems(&h, "T-RVW-303");
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("미상(판정 무효)") && problems[0].contains("판정 추출 진단"));
}

#[test]
fn review_residual_reads_the_latest_review_round() {
    let h = live_board();
    ticket_with_rounds(&h, "T-RVW-304", "", &[
        (1, "code-reviewer", reviewer_round_text("F-001")),
        (2, "developer", developer_round_text("F-001")),
        (3, "code-reviewer", passed_review_round_text()),
    ]);
    assert!(!review_problems(&h, "T-RVW-304").iter().any(|item| item.contains("code-reviewer 리뷰 라운드")));
}

#[test]
fn review_absence_is_non_target_for_existing_tickets() {
    let h = live_board();
    ticket_with_rounds(&h, "T-RVW-305", "", &[]);
    assert!(review_problems(&h, "T-RVW-305").is_empty());
}

// ── status-mention 경고 제거, log 확인 ────────────────────────────────────

#[test]
fn status_mention_warning_gone_when_status_lacks_ticket() {
    let h = live_board();
    h.write(".project_manager/wiki/status.md", "# Status\n\n| 모듈 | 판정 |\n|---|---|\n| core | OK |\n");
    let (problems, run) = check_with(&h, "T-0104", &dod_body(&["- [x] 코드"]), &[]);
    for fragment in WARNING_FRAGMENTS {
        assert!(!run.err.contains(fragment), "{}", run.err);
    }
    assert!(problems.is_empty(), "{problems:?}");
}

#[test]
fn status_mention_warning_gone_even_without_status_file() {
    let h = live_board();
    assert!(!h.pm_dir().join("wiki/status.md").exists());
    let (problems, run) = check_with(&h, "T-0104", &dod_body(&["- [x] 코드"]), &[]);
    for fragment in WARNING_FRAGMENTS {
        assert!(!run.err.contains(fragment), "{}", run.err);
    }
    assert!(problems.is_empty(), "{problems:?}");
}

fn complete_without_log_flag(h: &Home, tid: &str) -> (Vec<String>, Run) {
    let path = seed_ticket(h, tid, &dod_body(&["- [x] 코드"]), "claimed");
    let run = h.pm_env(&["complete", tid, "--tests-pass"], &[SESSION]);
    let problems = problems_of(&run);
    assert_eq!(path.exists(), !problems.is_empty());
    (problems, run)
}

#[test]
fn log_mention_check_blocks_when_log_lacks_ticket() {
    let h = live_board();
    h.write(".project_manager/wiki/log/current.md", "# Log\n\n다른 작업만 기록됨 — 이 ticket 미언급.\n");
    let (problems, run) = complete_without_log_flag(&h, "T-0104");
    assert_eq!(run.code, 1);
    assert!(has(&problems, &["T-0104", "log/current.md"]), "{problems:?}");
}

#[test]
fn log_mention_check_passes_when_log_mentions_ticket() {
    let h = live_board();
    h.write(".project_manager/wiki/log/current.md", "# Log\n\n- T-0104 완료: 통과 조건 일치.\n");
    h.write(".project_manager/wiki/status.md", "# Status\n\n| 모듈 | 판정 |\n|---|---|\n| core | OK |\n");
    let (problems, run) = complete_without_log_flag(&h, "T-0104");
    assert_eq!(run.code, 0, "{run:?}");
    assert!(problems.is_empty());
    for fragment in WARNING_FRAGMENTS {
        assert!(!run.err.contains(fragment));
    }
}

// ── DoD 기록 (T-0596·T-0602·T-0605) ──────────────────────────────────────

#[test]
fn dod_unchecked_item_blocks() {
    let problems = check("T-0596", &dod_body(&["- [x] 코드", "- [ ] 라이브 probe 실측"]));
    assert!(has(&problems, &["DoD 미체크", "라이브 probe 실측"]), "{problems:?}");
}

#[test]
fn dod_all_checked_passes() {
    assert!(check("T-0596", &dod_body(&["- [x] 코드", "- [X] 테스트", "  - [x] 들여쓴 하위 항목"])).is_empty());
}

#[test]
fn dod_deferred_with_reason_passes() {
    assert!(check("T-0596", &dod_body(&["- [x] 코드", "- [>] 라이브 probe 실측 (이월: 하네스 한도 소진·T-0600 귀속)"])).is_empty());
}

#[test]
fn dod_deferred_without_reason_blocks() {
    let problems = check("T-0596", &dod_body(&["- [x] 코드", "- [>] 라이브 probe 실측"]));
    assert!(has(&problems, &["이월 사유 누락"]), "{problems:?}");
}

#[test]
fn dod_deferred_with_empty_reason_blocks() {
    assert!(!check("T-0596", &dod_body(&["- [>] 라이브 probe 실측 (이월: )"])).is_empty());
}

#[test]
fn dod_unknown_mark_blocks() {
    assert!(has(&check("T-0596", &dod_body(&["- [~] 애매한 상태"])), &["DoD 미체크"]));
}

#[test]
fn dod_empty_bracket_blocks() {
    for line in ["- [] 빈 브라켓 항목", "* []빈 브라켓·공백 없음"] {
        let problems = check("T-0596", &dod_body(&["- [x] 코드", line]));
        assert!(has(&problems, &["DoD 미체크", "빈 브라켓"]), "{line}: {problems:?}");
    }
}

#[test]
fn dod_multichar_mark_is_an_unknown_marker() {
    for (line, mark) in [
        ("- [xx] 다문자 마커 항목", "xx"),
        ("- [ x] 앞 공백만 다른 게 아니라 두 글자", "x"),
        ("* [WIP] 진행 중 표기", "WIP"),
        ("+ [x?] 물음표 붙은 마커", "x?"),
    ] {
        let problems = check("T-0602", &dod_body(&["- [x] 코드", line]));
        if mark == "x" {
            assert!(problems.is_empty(), "{line}: {problems:?}");
        } else {
            assert!(has(&problems, &["DoD 미체크", mark]), "{line}: {problems:?}");
        }
    }
}

#[test]
fn dod_markdown_link_bullet_is_not_a_checkbox() {
    let body = dod_body(&["- [x] 코드", "- [산출물 보고서](.project_manager/wiki/raw/report.md) 첨부", "- [참고][ref-1] 표기", "- [[architecture]] 절 갱신"]);
    assert!(check("T-0602", &body).is_empty());
}

#[test]
fn dod_prefix_heading_cannot_hide_the_real_section() {
    let body = "# T-0602 — 픽스처\n\n## 목표\n통과 조건 판정 입력.\n\n## 완료 조건 검토 이력\n- 2026-08-09 PM 이 구두로 확인했다.\n\n## 완료 조건 (Definition of Done)\n- [ ] 진짜 미체크 항목\n\n## 참고\n- 없음\n";
    assert!(has(&check("T-0602", body), &["진짜 미체크 항목"]));
}

#[test]
fn dod_heading_with_a_parenthesized_subtitle_is_the_section() {
    for heading in ["## 완료 조건", "## 완료 조건 (Definition of Done)", "## 완료 조건 (DoD)"] {
        let problems = check("T-0602", &dod_body_in(&["- [ ] 미체크 항목"], heading));
        assert!(has(&problems, &["미체크 항목"]), "{heading}: {problems:?}");
    }
}

#[test]
fn dod_unidentifiable_heading_blocks_instead_of_passing() {
    let body = dod_body_in(&["- [ ] 미체크 항목"], "## 완료 조건 (Definition of Done) — falsifiable verdict");
    assert!(has(&check("T-0602", &body), &["헤딩 형식"]));
}

#[test]
fn dod_check_ignores_checkboxes_outside_dod_section() {
    let body = format!("{}\n## 메모\n- [ ] 다음 세션 후보 아이디어\n", dod_body(&["- [x] 코드"]));
    assert!(check("T-0596", &body).is_empty());
}

#[test]
fn dod_check_ignores_fenced_code_examples() {
    let body = dod_body(&["- [x] 코드", "", "```", "- [ ] 예시일 뿐(이 줄은 판정 대상 아님)", "```"]);
    assert!(check("T-0596", &body).is_empty());
}

#[test]
fn dod_section_anchor_ignores_fenced_heading_quotes() {
    let quoted_before = "# T-0596 — 픽스처\n\n## 목표\n문서에 문법을 인용한다.\n\n```markdown\n## 완료 조건 (Definition of Done)\n- [x] 인용된 예시\n```\n\n## 완료 조건 (Definition of Done)\n- [ ] 진짜 미체크 항목\n\n## 참고\n- 없음\n";
    assert!(has(&check("T-0596", quoted_before), &["진짜 미체크 항목"]));
    let quoted_inside = dod_body(&["- [x] 앞 항목", "", "```markdown", "## 참고", "```", "", "- [ ] 펜스 뒤 미체크 항목"]);
    assert!(has(&check("T-0596", &quoted_inside), &["펜스 뒤 미체크 항목"]));
}

#[test]
fn dod_check_detects_all_markdown_bullet_markers() {
    for bullet in ["-", "*", "+"] {
        let problems = check("T-0596", &dod_body(&[&format!("{bullet} [ ] {bullet} 표기 미체크 항목")]));
        assert!(has(&problems, &["DoD 미체크"]), "{bullet}: {problems:?}");
    }
}

#[test]
fn dod_prose_or_missing_section_blocks() {
    let prose = check("T-0596", &dod_body(&["완료 조건을 산문으로만 적은 옛 티켓."]));
    let missing = check("T-0001", "# T-0001 — 옛 티켓\n\n## 목표\n옛 형식.\n\n## 참고\n- 없음\n");
    assert!(has(&prose, &["체크박스 0개"]), "{prose:?}");
    assert!(has(&missing, &["절 부재"]), "{missing:?}");
}

#[test]
fn dod_all_deferred_blocks_and_points_at_discard() {
    let problems = check("T-0596", &dod_body(&["- [>] 코드 (이월: T-0766 으로 병합·PM 판정)", "- [>] 테스트 (이월: T-0766 으로 병합·PM 판정)"]));
    assert!(has(&problems, &["전량 이월", "discard"]), "{problems:?}");
}

#[test]
fn dod_unchecked_only_is_not_diagnosed_as_all_deferred() {
    let problems = check("T-0596", &dod_body(&["- [ ] 아직 안 한 항목"]));
    assert!(has(&problems, &["DoD 미체크"]) && !has(&problems, &["전량 이월"]), "{problems:?}");
}

#[test]
fn dod_unknown_marker_only_is_not_diagnosed_as_all_deferred() {
    let problems = check("T-0596", &dod_body(&["- [?] 통과 형식이 아닌 마커 항목"]));
    assert!(has(&problems, &["DoD 미체크"]) && !has(&problems, &["전량 이월"]), "{problems:?}");
}

#[test]
fn dod_deferral_without_reason_only_is_not_diagnosed_as_all_deferred() {
    let problems = check("T-0596", &dod_body(&["- [>] 사유 없는 이월 항목"]));
    assert!(has(&problems, &["이월 사유 누락"]) && !has(&problems, &["전량 이월"]), "{problems:?}");
}

#[test]
fn dod_unchecked_mixed_with_valid_deferral_is_not_all_deferred() {
    let problems = check("T-0596", &dod_body(&["- [>] 문서 (이월: 후속 티켓 귀속)", "- [ ] 아직 안 한 항목"]));
    assert!(has(&problems, &["DoD 미체크"]) && !has(&problems, &["전량 이월"]), "{problems:?}");
}

#[test]
fn dod_all_deferred_message_counts_valid_deferrals() {
    let problems = check("T-0596", &dod_body(&["- [>] 코드 (이월: 다른 티켓으로 병합)", "- [>] 테스트 (이월: 다른 티켓으로 병합)", "- [>] 문서 (이월: 다른 티켓으로 병합)"]));
    assert!(has(&problems, &["사유 있는 이월 3 / 체크박스 3개"]), "{problems:?}");
}

#[test]
fn dod_partial_deferral_still_passes() {
    let body = dod_body(&["- [x] 코드", "- [>] 라이브 probe 실측 (이월: 하네스 한도 소진·T-0600 귀속)", "- [>] 문서 (이월: 후속 T-0601 귀속)"]);
    assert!(check("T-0596", &body).is_empty());
}

#[test]
fn complete_check_without_body_skips_dod() {
    // Python 은 본문 인자를 빼고 부르는 옛 호출을 본다. Rust 에는 그 호출이 없고(명령은 늘 본문을 넘긴다) 본문이 빈 티켓은 DoD 절 부재로
    // 막힌다. 본문 없는 판정이 "통과" 로 새지 않는지를 이 자리에서 본다.
    let problems = check("T-0596", "");
    assert!(has(&problems, &["절 부재"]), "{problems:?}");
}

// ── 묶음 연결 ────────────────────────────────────────────────────────────

/// board git 홈의 live_board — 쓰는 명령의 board git 커밋 수로 동기 호출 여부를 본다.
fn live_git_board() -> Home {
    let h = Home::board_git("complete-git", Some("t"), true);
    for status in common::STATUS_DIRS {
        std::fs::create_dir_all(h.tickets().join(status)).unwrap();
    }
    h
}

/// board 저장소의 커밋 수. 시험이 심은 티켓은 먼저 커밋한다.
fn commits(h: &Home) -> usize {
    common::share_seeds(&h.tmp, &h.root);
    git(&h.tmp, &h.board_root, &["rev-list", "--count", "HEAD"]).trim().parse().unwrap()
}

fn seed_cluster(h: &Home, cluster: &str, tickets: &[&str], status: &str) -> PathBuf {
    let path = h.tickets().join("clusters").join(format!("{cluster}.md"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let members: String = tickets.iter().map(|tid| format!("- {tid}\n")).collect();
    std::fs::write(&path, format!("---\nid: {cluster}\ntickets:\n{members}base_branch: task/main\nbranch: task/fixture\nspike: null\nbudget: {{}}\nstatus: {status}\n---\n")).unwrap();
    path
}

fn seed_member(h: &Home, tid: &str) -> PathBuf {
    let path = seed_ticket(h, tid, &dod_body(&["- [x] 코드"]), "claimed");
    let text = std::fs::read_to_string(&path).unwrap().replace("tags: []", "cluster: C-check\ntags: []");
    std::fs::write(&path, text).unwrap();
    path
}

#[test]
fn cluster_member_complete_requires_exact_closer_binding() {
    let h = live_git_board();
    let tid = "T-9882";
    let claimed = seed_member(&h, tid);
    let record = seed_cluster(&h, "C-check", &[tid], "closing");
    let (ticket_before, record_before, commits_before) = (std::fs::read(&claimed).unwrap(), std::fs::read(&record).unwrap(), commits(&h));
    let run = complete(&h, tid, &[]);
    assert_eq!(run.code, 1);
    assert!(run.err.contains("direct complete"), "{}", run.err);
    assert_eq!((std::fs::read(&claimed).unwrap(), std::fs::read(&record).unwrap(), commits(&h)), (ticket_before.clone(), record_before.clone(), commits_before));
    assert_eq!(complete(&h, tid, &["--cluster-close", "C-other"]).code, 1);
    assert_eq!((std::fs::read(&claimed).unwrap(), std::fs::read(&record).unwrap(), commits(&h)), (ticket_before, record_before, commits_before));
    let run = complete(&h, tid, &["--cluster-close", "C-check"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(!claimed.exists() && h.find(tid, "done").is_some());
    assert_eq!(commits(&h), commits_before + 1, "완료 뒤 board git 동기가 한 번");
}

#[test]
fn cluster_close_binding_requires_closing_records() {
    let h = live_git_board();
    let tid = "T-9886";
    let claimed = seed_member(&h, tid);
    seed_cluster(&h, "C-check", &[tid], "open");
    let commits_before = commits(&h);
    for status in ["open", "review", "fix", "closed"] {
        let record = seed_cluster(&h, "C-check", &[tid], status);
        let (ticket_before, record_before) = (std::fs::read(&claimed).unwrap(), std::fs::read(&record).unwrap());
        let run = complete(&h, tid, &["--cluster-close", "C-check"]);
        assert_eq!(run.code, 1, "{status}");
        if status == "closed" {
            assert!(run.err.contains("묶음 기록은 closed인데"), "{}", run.err);
        } else {
            assert!(run.err.contains("closing") && run.err.contains(&format!("(현재 {status})")) && run.err.contains("pm finish --cluster C-check"), "{}", run.err);
        }
        assert_eq!((std::fs::read(&claimed).unwrap(), std::fs::read(&record).unwrap()), (ticket_before, record_before), "{status}");
        assert_eq!(commits(&h), commits_before, "{status}");
    }
    seed_cluster(&h, "C-check", &[tid], "closing");
    assert_eq!(complete(&h, tid, &["--cluster-close", "C-check"]).code, 0);
    assert!(h.find(tid, "done").is_some());
    assert_eq!(commits(&h), commits_before + 1);
    let legacy = "T-9887";
    let legacy_path = seed_ticket(&h, legacy, &dod_body(&["- [x] 코드"]), "claimed");
    assert_eq!(complete(&h, legacy, &["--cluster-close", &format!("C-{legacy}")]).code, 0);
    assert!(!legacy_path.exists());
}

#[test]
fn legacy_ticket_completes_with_its_size_one_binding() {
    let h = live_board();
    let tid = "T-9884";
    let claimed = seed_ticket(&h, tid, &dod_body(&["- [x] 코드"]), "claimed");
    assert!(!std::fs::read_to_string(&claimed).unwrap().contains("cluster:"));
    assert!(h.cluster(&format!("C-{tid}")).is_none(), "묶음 기록이 없어야 한다");
    let before = std::fs::read(&claimed).unwrap();
    let run = complete(&h, tid, &["--cluster-close", "C-other"]);
    assert_eq!(run.code, 1);
    assert_eq!(std::fs::read(&claimed).unwrap(), before);
    assert!(run.err.contains(&format!("C-{tid}")), "{}", run.err);
    assert_eq!(complete(&h, tid, &["--cluster-close", &format!("C-{tid}")]).code, 0);
    assert!(!claimed.exists() && h.find(tid, "done").is_some());
}

#[test]
fn cluster_binding_rejects_unreadable_record_catalog() {
    let h = live_git_board();
    let tid = "T-9885";
    let claimed = seed_member(&h, tid);
    let record = seed_cluster(&h, "C-check", &[tid], "closing");
    let broken = h.tickets().join("clusters/C-broken.md");
    std::fs::write(&broken, "---\nid: C-broken\ntickets: [T-9885\n---\n").unwrap();
    let (ticket_before, record_before, commits_before) = (std::fs::read(&claimed).unwrap(), std::fs::read(&record).unwrap(), commits(&h));
    let run = complete(&h, tid, &["--cluster-close", "C-check"]);
    assert_eq!(run.code, 1);
    assert!(run.err.contains("전수 확인할 수 없어"), "{}", run.err);
    assert_eq!((std::fs::read(&claimed).unwrap(), std::fs::read(&record).unwrap(), commits(&h)), (ticket_before.clone(), record_before.clone(), commits_before));
    std::fs::write(&broken, "---\ntickets:\n- T-9885\nstatus: open\n---\n").unwrap();
    let run = complete(&h, tid, &["--cluster-close", "C-check"]);
    assert_eq!(run.code, 1);
    assert!(run.err.contains("id 선언이 없다"), "{}", run.err);
    assert_eq!((std::fs::read(&claimed).unwrap(), std::fs::read(&record).unwrap(), commits(&h)), (ticket_before, record_before, commits_before));
    std::fs::remove_file(&broken).unwrap();
    assert_eq!(complete(&h, tid, &["--cluster-close", "C-check"]).code, 0);
    assert!(h.find(tid, "done").is_some());
    assert_eq!(commits(&h), commits_before + 1);
}

// ── 실제 complete 경로 ───────────────────────────────────────────────────

#[test]
fn cmd_complete_blocks_unchecked_dod_and_keeps_ticket_claimed() {
    let h = live_board();
    let path = seed_ticket(&h, "T-9001", &dod_body(&["- [x] 코드", "- [ ] 라이브 probe 실측"]), "claimed");
    let run = complete(&h, "T-9001", &[]);
    assert_eq!(run.code, 1);
    assert!(path.exists() && h.find("T-9001", "done").is_none());
    assert!(run.err.contains("sync check failed") && run.err.contains("DoD 미체크"), "{}", run.err);
}

#[test]
fn cmd_complete_passes_with_checked_and_deferred_dod() {
    let h = live_board();
    seed_ticket(&h, "T-9002", &dod_body(&["- [x] 코드", "- [>] 라이브 probe 실측 (이월: 하네스 한도 소진·T-0600 귀속)"]), "claimed");
    assert_eq!(complete(&h, "T-9002", &[]).code, 0);
    assert!(h.find("T-9002", "done").is_some());
}

#[test]
fn cmd_complete_blocks_an_undisposed_review_must_fix() {
    let h = live_board();
    let tid = "T-9902";
    let claimed = seed_ticket(&h, tid, &dod_body(&["- [x] 코드"]), "claimed");
    write_round(&h, tid, "01-code-reviewer.md", &reviewer_round_text("F-001"));
    let run = complete(&h, tid, &[]);
    assert_eq!(run.code, 1);
    assert!(claimed.exists());
    assert!(run.err.contains("code-reviewer 리뷰 라운드 01"), "{}", run.err);
    let rejected = r#"{"version":1,"reviewer_ordinal":1,"dispositions":[{"id":"F-001","decision":"rejected","reason":"PM 기각 근거","scope":"","prerequisite":""}]}"#;
    let text = std::fs::read_to_string(&claimed).unwrap();
    std::fs::write(&claimed, format!("{text}\n```pm-review-disposition-v1\n{rejected}\n```\n")).unwrap();
    assert_eq!(complete(&h, tid, &[]).code, 0);
    assert!(h.find(tid, "done").is_some());
}

#[test]
fn done_tickets_are_not_retroactively_checked() {
    let h = live_board();
    let legacy = seed_ticket(&h, "T-9003", &dod_body(&["- [ ] 옛 티켓의 미체크 항목"]), "done");
    let before = std::fs::read(&legacy).unwrap();
    seed_ticket(&h, "T-9004", &dod_body(&["- [x] 코드"]), "claimed");
    assert_eq!(complete(&h, "T-9004", &[]).code, 0);
    assert_eq!(std::fs::read(&legacy).unwrap(), before);
}

const DUPLICATE_DOD_BODY: &str = "# T-0605 — 픽스처\n\n## 목표\n통과 조건 판정 입력.\n\n## 완료 조건 (Definition of Done)\n- [x] 앞 절은 전부 체크돼 있다\n\n## 참고\n- 없음\n\n## 완료 조건 (Definition of Done)\n- [ ] 뒤 절에 남은 미체크 항목\n\n## 메모\n";

#[test]
fn a_second_dod_section_cannot_hide_unchecked_items() {
    assert!(has(&check("T-0605", DUPLICATE_DOD_BODY), &["뒤 절에 남은 미체크 항목"]));
}

#[test]
fn every_dod_section_is_summed_not_just_the_first() {
    let body = "# T-0605 — 픽스처\n\n## 목표\n통과 조건 판정 입력.\n\n## 완료 조건 (Definition of Done)\n- [ ] 앞 절 항목\n\n## 참고\n- 없음\n\n## 완료 조건 (Definition of Done)\n- [ ] 뒤 절 항목\n\n## 메모\n";
    let problems = dod_open_items(body);
    let unchecked: Vec<&String> = problems.iter().filter(|p| p.contains("DoD 미체크")).collect();
    assert_eq!(unchecked.len(), 2, "{problems:?}");
    assert!(unchecked.iter().any(|p| p.contains("앞 절 항목")) && unchecked.iter().any(|p| p.contains("뒤 절 항목")));
    // 같은 본문을 실제 complete 로도 돌려 두 절의 사유가 모두 거절 목록에 오른다.
    let via_command = check("T-0605", body);
    assert!(has(&via_command, &["앞 절 항목"]) && has(&via_command, &["뒤 절 항목"]), "{via_command:?}");
}

#[test]
fn duplicate_sections_fully_checked_still_pass() {
    let body = "# T-0605 — 픽스처\n\n## 목표\n통과 조건 판정 입력.\n\n## 완료 조건 (Definition of Done)\n- [x] 앞 절 항목\n\n## 참고\n- 없음\n\n## 완료 조건 (Definition of Done)\n- [>] 뒤 절 항목 (이월: 하네스 한도 소진·다음 묶음 귀속)\n\n## 메모\n";
    assert!(check("T-0605", body).is_empty());
}

#[test]
fn a_single_dod_section_is_unchanged() {
    assert!(dod_open_items(&dod_body(&["- [x] 코드"])).is_empty());
    assert_eq!(dod_section_texts(&dod_body(&["- [x] 코드"])), ["- [x] 코드\n"]);
}

#[test]
fn cmd_complete_blocks_on_a_hidden_second_dod_section() {
    let h = live_board();
    let path = seed_ticket(&h, "T-9005", DUPLICATE_DOD_BODY, "claimed");
    let run = complete(&h, "T-9005", &[]);
    assert_eq!(run.code, 1);
    assert!(path.exists() && h.find("T-9005", "done").is_none());
    assert!(run.err.contains("DoD 미체크"));
}

// ── 라운드 판정 ──────────────────────────────────────────────────────────

fn collected_round_text(role: &str) -> String {
    format!("## 라벨 ({role} · 2026-01-02)\n\n실제 산출.\n")
}

/// 예약 직후 빈 양식(Python `render_round_form(role, …, today="2026-01-02")` 을 이 픽스처 티켓으로 돌린 글).
const DEVELOPER_FORM: &str = "## 구현 보충 (developer · 2026-01-02)\n\n## 변경 파일\n- `<경로>`: <변경 내용과 이유>\n\n## 신규 테스트\n- 추가한 테스트: <N개 · 파일/케이스>\n\n## DoD evidence\n- <완료 조건>: <충족 근거>\n\n## 민감도\n- <상수/가드 임시 변경 → red, 복원 → green 실측>\n\n## 배운 점\n- <모듈 문서에 남길 사실을 한 건씩. 없으면 \"없음\">\n";
const REVIEWER_FORM: &str = "## 리뷰 (code-reviewer · 2026-01-02)\n\n<!-- 모든 finding의 fix_contract 여섯 문자열은 구체값으로 채운다 — angle-bracket metavariable와 parser 금지어(todo·tbd·placeholder·n/a·na·none·미정·미기재)를 쓰지 않는다. fix_contract.test는 새 시험 추가·수정이면 그 시험 파일 경로로 시작한다(구분자 / 가 든 경로, 최상위 파일은 ./이름). 기존 시험 재실행은 existing: 다음 공백 뒤에 그 경로를 적는다. 경로 뒤 설명에 적은 다른 파일은 연결하지 않는다. 트리 안 경로는 새 시험이면 그 파일의 변경을, 기존 시험이면 실재 파일과 location 수정 경로 변경을 요구한다. 절대 경로와 트리 밖 경로는 파일을 보지 않는다. command는 실제 실행한다. 시험 경로가 없는 지적은 location 수정 경로 변경을 요구한다. -->\n## must-fix\n<!-- 이번 라운드의 새 finding 은 `F-001` 부터 연번으로 매긴다 — finding ID 는 티켓 전역 유일이라 명세·앞 라운드에 이미 있는 번호를 다시 선언하면 이 라운드를 돌려받지 못한다. -->\n- <없음 또는 finding ID 나열(F-NNN)·증거와 권고는 아래 블록>\n\n## 판정\n판정: <통과|반려> · finding <N>건(must-fix <N>건)\n\n```pm-review-v1\n{\"version\":3,\"findings\":[{\"id\":\"F-001\",\"class\":\"<implementation-defect|spec-violation|design-proposal>\",\"severity\":\"<must-fix|should-fix|suggestion>\",\"authority\":\"\",\"evidence\":\"\",\"recommendation\":\"\",\"fix_contract\":{\"location\":\"<잘못된 코드 위치(file:line 또는 symbol)>\",\"failure\":\"<현재 잘못된 거동과 재현 조건>\",\"design\":\"<수정 설계와 보존할 불변식>\",\"test\":\"<추가할 회귀 테스트 파일/케이스 · 첫 공백 구분 토큰 하나만 결속한다(여러 파일은 계약 행을 여러 개 쓴다)>\",\"command\":\"<추가 테스트 실행 명령(shell 메타문자 없는 단일 명령)>\",\"expected\":\"<성공 output에 포함될 짧은 문자열>\"},\"design_change\":false}],\"confirmations\":[{\"id\":\"F-NNN\",\"status\":\"<resolved|unresolved|regressed>\",\"evidence\":\"\"}]}\n```\n";

#[test]
fn round_gap_blocks_completion() {
    let h = live_board();
    let path = seed_ticket(&h, "T-9101", &dod_body(&["- [x] 코드"]), "claimed");
    write_round(&h, "T-9101", "01-developer.md", &collected_round_text("developer"));
    write_round(&h, "T-9101", "03-code-reviewer.md", &collected_round_text("code-reviewer"));
    let run = complete(&h, "T-9101", &[]);
    assert!(run.code == 1 && path.exists() && h.find("T-9101", "done").is_none());
    assert!(run.err.contains("round-gap") && run.err.contains("02"), "{}", run.err);
}

#[test]
fn round_duplicate_blocks_completion() {
    let h = live_board();
    let path = seed_ticket(&h, "T-9102", &dod_body(&["- [x] 코드"]), "claimed");
    write_round(&h, "T-9102", "01-developer.md", &collected_round_text("developer"));
    write_round(&h, "T-9102", "01-architect.md", &collected_round_text("architect"));
    let run = complete(&h, "T-9102", &[]);
    assert!(run.code == 1 && path.exists());
    assert!(run.err.contains("round-dup"), "{}", run.err);
}

#[test]
fn pending_round_does_not_block_completion() {
    let h = live_board();
    seed_ticket(&h, "T-9103", &dod_body(&["- [x] 코드"]), "claimed");
    write_round(&h, "T-9103", "01-developer.md", DEVELOPER_FORM);
    let run = complete(&h, "T-9103", &[]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(h.find("T-9103", "done").is_some());
    assert!(run.err.contains("round-pending") && run.err.contains("01-developer.md"), "{}", run.err);
}

#[test]
fn pending_round_survives_a_sibling_collect_in_the_check() {
    let h = live_board();
    seed_ticket(&h, "T-9107", &dod_body(&["- [x] 코드"]), "claimed");
    write_round(&h, "T-9107", "01-code-reviewer.md", &passed_review_round_text());
    write_round(&h, "T-9107", "02-code-reviewer.md", REVIEWER_FORM);
    let run = complete(&h, "T-9107", &[]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.err.contains("round-pending") && run.err.contains("02-code-reviewer.md"), "{}", run.err);
}

#[test]
fn round_name_violation_is_information_only() {
    // Python 은 순번 판정 함수를 직접 불러 빈 목록을 본다. 실행 파일에서는 이름 위반 줄이 정보로 나오고, 순번 판정의 차단 사유(round-gap·
    // round-dup)는 없으며, 라운드를 읽지 못해 리뷰 판정 불능으로만 막히는지 본다.
    let h = live_board();
    let path = seed_ticket(&h, "T-9104", &dod_body(&["- [x] 코드"]), "claimed");
    write_round(&h, "T-9104", "notes.md", "라운드가 아닌 파일\n");
    let run = complete(&h, "T-9104", &[]);
    assert_eq!(run.code, 1);
    assert!(path.exists());
    assert!(run.err.contains("round-name"), "{}", run.err);
    let problems = problems_of(&run);
    assert!(!has(&problems, &["round-gap"]) && !has(&problems, &["round-dup"]), "{problems:?}");
    assert!(run.err.contains("남은 리뷰 항목을 판정할 수 없습니다"), "{}", run.err);
}

#[test]
fn collected_rounds_in_sequence_pass_the_check() {
    let h = live_board();
    seed_ticket(&h, "T-9105", &dod_body(&["- [x] 코드"]), "claimed");
    write_round(&h, "T-9105", "01-developer.md", &collected_round_text("developer"));
    write_round(&h, "T-9105", "02-code-reviewer.md", &passed_review_round_text());
    assert_eq!(complete(&h, "T-9105", &[]).code, 0);
    assert!(h.find("T-9105", "done").is_some());
}

#[test]
fn check_without_rounds_directory_is_silent() {
    let h = live_board();
    let (problems, run) = check_with(&h, "T-9106", &dod_body(&["- [x] 코드"]), &[]);
    assert!(problems.is_empty());
    assert!(!run.err.contains("round-"), "{}", run.err);
}

// ── test_board_git_sync.py ───────────────────────────────────────────────

#[test]
fn complete_with_an_unreachable_remote_changes_nothing() {
    let h = Home::board_git("offline", Some("me"), true);
    let task = "binding-task";
    h.product_slot("binding", 1, task);
    let fm = common::map(vec![
        ("id", common::s("T-0001")), ("title", common::s("t")), ("status", common::s("open")),
        ("claimed_by", pm_pycompat::pyyaml::Value::Null), ("depends_on", common::seq(&[])),
    ]);
    h.put("T-0001", "open", &fm, "# T-0001 — t\n\n## 목표\nx\n\n## 완료 조건 (Definition of Done)\n- [x] 구현\n");
    assert_eq!(h.pm(&["claim", "T-0001", "--task", task, "--user", "me"]).code, 0);
    let claimed = std::fs::read(h.at("T-0001", "claimed")).unwrap();
    let away = h.tmp.0.join("away.git");
    std::fs::rename(h.remote(), &away).unwrap();
    let args = ["complete", "T-0001", "--tests-pass", "--allow-missing-log", "--task", task];
    let run = h.pm(&args);
    assert_eq!((run.code, run.out.as_str()), (1, ""), "{run:?}");
    assert!(run.err.contains("원격에 닿지 못했다. 바뀐 것은 없다"), "{}", run.err);
    assert_eq!(std::fs::read(h.at("T-0001", "claimed")).unwrap(), claimed);
    assert!(h.find("T-0001", "done").is_none());
    // 원격이 돌아오면 같은 명령이 그대로 된다.
    std::fs::rename(&away, h.remote()).unwrap();
    assert_eq!(h.pm(&args).code, 0);
    assert!(h.find("T-0001", "done").is_some());
}
