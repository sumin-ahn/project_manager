//! `pm domain` 명령 시험(R5-02 설계 8장·10장 다른 동작 16~20·25).
//!
//! Python `test_domain.py` 의 CLI 시험이다(`test_domain_coverage.py` 의 coverage 몫은 명령과 함께 지웠다). Python 은 함수 바꿔 끼우기(`page_stale`·`_touches_from_ticket`
//! 등)로 상황을 만들었고 여기서는 실제 홈(git 저장소·티켓 파일·대여 기록·`local.conf`)으로 만든다. 낡음은 `updated` 를 커밋 날짜보다
//! 앞(2020-01-01)이나 뒤(2999-01-01)로 두어 정한다.

use crate::common;
use crate::logadr_support;

use logadr_support::*;

const DOMAIN: &str = ".project_manager/wiki/domain";
const SLOT: &str = "work/project_manager_1";
const STALE: &str = "updated: 2020-01-01";
const FRESH: &str = "updated: 2999-01-01";

fn page(h: &LHome, name: &str, frontmatter: &str, body: &str) {
    h.write(&format!("{DOMAIN}/{name}"), &format!("---\n{frontmatter}\n---\n{body}"));
}

fn simple(h: &LHome, name: &str, title: &str, covers: &str) {
    page(h, name, &format!("title: {title}\ntype: concept\ncovers:\n  - {covers}\n{FRESH}"), "\nbody\n");
}

/// 티켓 하나(`touches` 는 YAML 값 글).
fn ticket(h: &LHome, id: &str, touches: &str) {
    h.write(&format!(".project_manager/wiki/tickets/open/{id}-fixture.md"), &format!("---\nid: {id}\ntitle: fixture\nstatus: open\ntouches: {touches}\n---\nbody\n"));
}

fn git_home(tag: &str) -> LHome {
    let h = LHome::new(tag);
    h.git_init();
    h
}

/// 홈 뿌리를 git 저장소로 둔 홈(PM 홈은 git 저장소다 — 낡음 판정이 `self` 저장소의 HEAD 를 읽는다).
/// 슬롯 `work/project_manager_1`(git 저장소)을 대여 기록에 두고 upstream 을 그 슬롯으로 둔 홈.
fn slot_home(tag: &str) -> LHome {
    let h = LHome::new(tag);
    h.write(".project_manager/.local/worktree-leases.json", r#"{"leases":[{"slot":"work/project_manager_1","repo":"project_manager","session":"","state":"idle"}]}"#);
    let slot = h.path(SLOT);
    std::fs::create_dir_all(&slot).unwrap();
    common::git(&h.tmp, &slot, &["init", "-q"]);
    common::git(&h.tmp, &slot, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    h.write(".project_manager/local.conf", &format!("upstream.path={}\n", slot.display()));
    h
}

fn upstream_page(h: &LHome, name: &str, title: &str, covers: &str) {
    page(h, name, &format!("title: {title}\ntype: concept\nrepo: upstream\ncovers:\n  - {covers}\n{FRESH}"), "\nbody\n");
}

// ── list ──

/// `test_main_list_empty`.
#[test]
fn main_list_empty() {
    let h = LHome::new("dom-list0");
    assert_eq!(h.ok(&["domain", "list"]).out, "(domain 페이지 없음)\n");
}

/// `test_main_list_renders_pages` — 줄 꼴 `<표시>제목  ·  type  ·  covers  ·  updated`(날짜는 YAML 날짜의 `str`, 없으면 빈 글).
#[test]
fn main_list_renders_pages() {
    let h = git_home("dom-list");
    page(&h, "p.md", "title: 데모페이지\ntype: guide\ncovers:\n  - src/x/**\n  - src/y.py\nupdated: 2026-06-19", "\nbody\n");
    page(&h, "q.md", "title: 둘째\ntype: concept", "\nbody\n");
    assert_eq!(h.ok(&["domain", "list"]).out, "  데모페이지  ·  guide  ·  src/x/**,src/y.py  ·  2026-06-19\n  둘째  ·  concept  ·    ·  \n");
}

/// `test_list_marks_stale_page_with_warning`·`test_list_fresh_and_unknown_have_no_warning` — 실제 커밋 날짜로 판정.
#[test]
fn list_marks_stale_page_with_warning() {
    let h = LHome::new("dom-stale");
    h.write("src/x/a.py", "x\n");
    page(&h, "old.md", &format!("title: 낡은페이지\ntype: concept\ncovers:\n  - src/x/**\n{STALE}"), "\nbody\n");
    page(&h, "new.md", &format!("title: 최신\ntype: concept\ncovers:\n  - src/x/**\n{FRESH}"), "\nbody\n");
    page(&h, "unk.md", "title: 미상\ntype: concept", "\nbody\n");
    h.git_init();
    let out = h.ok(&["domain", "list"]).out;
    assert_eq!(
        out,
        "  최신  ·  concept  ·  src/x/**  ·  2999-01-01\n⚠ 낡은페이지  ·  concept  ·  src/x/**  ·  2020-01-01\n  미상  ·  concept  ·    ·  \n"
    );
}

/// `test_list_stale_marker_uses_page_owner_runner` — `repo: upstream` 페이지는 upstream 저장소의 커밋으로 판정한다.
#[test]
fn list_stale_marker_uses_page_owner_repository() {
    let h = slot_home("dom-owner");
    let slot = h.path(SLOT);
    h.write(&format!("{SLOT}/src/x/a.py"), "x\n");
    common::git(&h.tmp, &slot, &["add", "-A"]);
    common::git(&h.tmp, &slot, &["commit", "-q", "-m", "owner"]);
    page(&h, "p.md", &format!("title: 원본소유\ntype: concept\nrepo: upstream\ncovers:\n  - src/x/**\n{STALE}"), "\nbody\n");
    // 홈 자신에는 src/x 가 없다 — 표시가 붙으면 소유 저장소에서 판정한 것이다.
    h.git_init();
    assert!(h.ok(&["domain", "list"]).out.starts_with("⚠ 원본소유  ·  "));
}

// ── affected ──

/// `test_affected_touches_renders_matched`·`test_affected_touches_comma_separated_union`.
#[test]
fn affected_touches_renders_matched_union() {
    let h = git_home("dom-aff");
    simple(&h, "a.md", "A", "src/a/**");
    simple(&h, "b.md", "B", "src/b/**");
    assert_eq!(h.ok(&["domain", "affected", "--touches", "src/a/x.py, src/b/y.py,,"]).out, "  A  ·  src/a/**\n  B  ·  src/b/**\n");
}

/// `test_affected_no_match_prints_none_message`.
#[test]
fn affected_no_match_prints_none_message() {
    let h = git_home("dom-aff0");
    simple(&h, "a.md", "A", "src/a/**");
    assert_eq!(h.ok(&["domain", "affected", "--touches", "other/unrelated.py"]).out, "(영향 domain 페이지 없음)\n");
}

/// `test_affected_marks_stale_page_with_warning`.
#[test]
fn affected_marks_stale_page_with_warning() {
    let h = LHome::new("dom-aff-stale");
    h.write("src/analysis/x.py", "x\n");
    page(&h, "a.md", &format!("title: 영향낡음\ntype: concept\ncovers:\n  - src/analysis/**\n{STALE}"), "\nbody\n");
    h.git_init();
    assert_eq!(h.ok(&["domain", "affected", "--touches", "src/analysis/x.py"]).out, "⚠ 영향낡음  ·  src/analysis/**\n");
}

/// `test_affected_ticket_reads_touches_via_board`·`test_touches_from_ticket_strips_*`·`test_affected_ticket_whitespace_touches_match_both`.
#[test]
fn affected_ticket_reads_and_strips_touches() {
    let h = git_home("dom-aff-ticket");
    simple(&h, "a.md", "A", "src/a.py");
    simple(&h, "b.md", "B", "src/b.py");
    simple(&h, "c.md", "C", "src/c.py");
    ticket(&h, "T-9999", r#"["src/a.py", " src/b.py", "  ", "	src/c.py ", "none"]"#);
    assert_eq!(h.ok(&["domain", "affected", "--ticket", "T-9999"]).out, "  A  ·  src/a.py\n  B  ·  src/b.py\n  C  ·  src/c.py\n");
    ticket(&h, "T-0001", r#""  src/c.py  ""#);
    assert_eq!(h.ok(&["domain", "affected", "--ticket", "T-0001"]).out, "  C  ·  src/c.py\n");
    // 글이 아닌 값은 말없이 빼지 않고 티켓의 경로와 까닭으로 멈춘다.
    ticket(&h, "T-0002", r#"["src/a.py", 7]"#);
    let run = h.run(&["domain", "affected", "--ticket", "T-0002"]);
    assert!(run.code == 1 && run.err.contains("T-0002") && run.err.contains("글이 아닌 값이 있다: int"), "{}{}", run.out, run.err);
}

/// `test_affected_ticket_no_touches_prints_none` — touches 없음·빈 글.
#[test]
fn affected_ticket_no_touches_prints_none() {
    let h = git_home("dom-aff-none");
    simple(&h, "a.md", "A", "src/a/**");
    ticket(&h, "T-0000", r#""   ""#);
    assert_eq!(h.ok(&["domain", "affected", "--ticket", "T-0000"]).out, "(영향 domain 페이지 없음)\n");
}

/// 없는 티켓은 엔진 오류(측정 D05 의 traceback 끝 줄과 같은 글).
#[test]
fn affected_missing_ticket_is_engine_error() {
    let h = LHome::new("dom-aff-miss");
    let run = h.run(&["domain", "affected", "--ticket", "T-0999"]);
    assert_eq!((run.code, run.out.as_str(), run.err.as_str()), (1, "", "[엔진 오류] OS 오류: ticket not found: T-0999\n"));
}

/// `test_affected_requires_ticket_or_touches`·`test_capture_requires_tickets_or_touches`·`test_capture_draft_requires_title`·
/// `test_capture_draft_invalid_type_rejected` — clap 해석 오류 2.
#[test]
fn usage_errors_are_clap_errors() {
    let h = LHome::new("dom-usage");
    for args in [
        &["domain"][..],
        &["domain", "affected"],
        &["domain", "affected", "--ticket", "T-1", "--touches", "a"],
        &["domain", "capture"],
        &["domain", "capture-draft"],
        &["domain", "capture-draft", "--title", "X", "--type", "bogus"],
    ] {
        assert_usage_error(&h.run(args));
    }
}

/// `test_affected_ticket_normalizes_pm_home_worktree_touch` — 슬롯 좌표 touch 는 슬롯 기준 상대 경로로 upstream 페이지를 찾는다.
#[test]
fn affected_ticket_normalizes_pm_home_worktree_touch() {
    let h = slot_home("dom-aff-slot");
    upstream_page(&h, "coordinates.md", "좌표계 페이지", "src/analysis/**");
    ticket(&h, "T-0473", &format!(r#"["{SLOT}/src/analysis/x.py"]"#));
    assert_eq!(h.ok(&["domain", "affected", "--ticket", "T-0473"]).out, "  좌표계 페이지  ·  src/analysis/**\n");
}

/// `test_affected_ticket_directory_touch_summons_exact_cover` — 슬롯 폴더 touch 는 슬롯 안 파일로 편다.
#[test]
fn affected_ticket_directory_touch_summons_exact_cover() {
    let h = slot_home("dom-aff-dir");
    h.write(&format!("{SLOT}/.project_manager/tools/domain.py"), "# covered\n");
    upstream_page(&h, "domain.md", "도메인 레이어", ".project_manager/tools/domain.py");
    ticket(&h, "T-0473", &format!(r#"["{SLOT}/.project_manager/tools"]"#));
    assert_eq!(h.ok(&["domain", "affected", "--ticket", "T-0473"]).out, "  도메인 레이어  ·  .project_manager/tools/domain.py\n");
}

/// `test_affected_ticket_worktree_slot_mismatch_warns_and_continues` 바꿔 옮김 — 대여 기록에 없는 슬롯 좌표는 엔진 오류(다른 동작 16).
#[test]
fn affected_ticket_worktree_slot_mismatch_is_engine_error() {
    let h = slot_home("dom-aff-bad");
    simple(&h, "valid.md", "유효 페이지", "src/valid.py");
    ticket(&h, "T-0473", r#"["work/project_manager_2/src/x.py", "src/valid.py"]"#);
    let run = h.run(&["domain", "affected", "--ticket", "T-0473"]);
    assert_eq!((run.code, run.out.as_str()), (1, ""));
    assert!(run.err.starts_with("[엔진 오류] RepoCoordinateError: touch 'work/project_manager_2/src/x.py' 좌표 정규화 실패 — touches slot 불일치: "), "{}", run.err);
}

/// `test_ticket_touch_unsafe_relative_warns_and_is_excluded_from_query` 바꿔 옮김 — 슬롯 전체·절대 경로 꼴은 엔진 오류.
#[test]
fn ticket_touch_unsafe_relative_is_engine_error() {
    for (touch, message) in [("work/project_manager_1/.", "slot 전체"), ("work/project_manager_1//abs", "절대경로")] {
        let h = slot_home("dom-unsafe");
        ticket(&h, "T-0473", &format!(r#"["{touch}"]"#));
        let run = h.run(&["domain", "affected", "--ticket", "T-0473"]);
        assert_eq!(run.code, 1, "{touch}");
        assert!(run.err.starts_with(&format!("[엔진 오류] RepoCoordinateError: touch '{touch}' 좌표 정규화 실패 — ")) && run.err.contains(message), "{}", run.err);
    }
}

/// `test_ticket_touches_without_worktree_prefix_skip_coordinate_loader` 바꿔 옮김 — 접두 없는 touch 는 대여 기록이 깨져 있어도
/// 통과한다(사전 판정 없이 같은 결과, 다른 동작 25).
#[test]
fn ticket_touches_without_worktree_prefix_ignore_broken_lease_record() {
    let h = git_home("dom-noprefix");
    h.write(".project_manager/.local/worktree-leases.json", "{깨진 기록");
    simple(&h, "a.md", "A", "src/a.py");
    ticket(&h, "T-0001", r#"["src/a.py", "tests"]"#);
    assert_eq!(h.ok(&["domain", "affected", "--ticket", "T-0001"]).out, "  A  ·  src/a.py\n");
}

/// 대여 기록을 읽지 못하면(좌표 touch 가 있을 때) rc 1 글(Python `except RuntimeError` 자리).
#[test]
fn unreadable_lease_record_is_reported_rc1() {
    let h = LHome::new("dom-lease-bad");
    std::fs::create_dir_all(h.path(SLOT)).unwrap();
    h.write(".project_manager/.local/worktree-leases.json", "{깨진 기록");
    ticket(&h, "T-0001", &format!(r#"["{SLOT}/src/a.py"]"#));
    let run = h.run(&["domain", "affected", "--ticket", "T-0001"]);
    assert_eq!((run.code, run.out.as_str()), (1, ""), "{run:?}");
    assert!(run.err.starts_with("domain: ticket T-0001 touches 좌표 정규화 실패 — "), "{}", run.err);
    let run = h.run(&["domain", "capture", "--tickets", "T-0001"]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.err.starts_with("domain: tickets touches 좌표 정규화 실패 — "), "{}", run.err);
}

// ── capture ──

const REPLACE_NOTE: &str = "  ※ 갱신 = 현재-진실을 *교체*(지금 유효한 서술로 고쳐 쓰기). 세션별 차이를 덧붙이지 마라 — '언제 왜 바뀌었나'는 log/ADR 몫이고 페이지는 링크만 건다(domain lint `history` 기준).\n";

/// `test_capture_touches_renders_affected_and_gap`·`test_capture_affected_prints_current_truth_replacement_rule`.
#[test]
fn capture_touches_renders_affected_and_gap() {
    let h = git_home("dom-cap");
    simple(&h, "a.md", "분석페이지", "src/analysis/**");
    let out = h.ok(&["domain", "capture", "--touches", "src/analysis/x.py, src/core/new.py"]).out;
    assert_eq!(out, format!("영향 페이지 (갱신 검토):\n{REPLACE_NOTE}    분석페이지  ·  src/analysis/**\ncoverage gap (후보 신규 페이지 — 담당 covers 없음):\n  src/core/new.py\n"));
}

/// `test_capture_directory_touch_renders_each_uncovered_file`.
#[test]
fn capture_directory_touch_renders_each_uncovered_file() {
    let h = LHome::new("dom-cap-dir");
    h.write("src/covered.py", "# covered\n");
    h.write("src/new.py", "# uncovered\n");
    simple(&h, "a.md", "담당페이지", "src/covered.py");
    h.git_init();
    let out = h.ok(&["domain", "capture", "--touches", "src"]).out;
    assert_eq!(out, format!("영향 페이지 (갱신 검토):\n{REPLACE_NOTE}    담당페이지  ·  src/covered.py\ncoverage gap (후보 신규 페이지 — 담당 covers 없음):\n  src/new.py\n"));
}

fn gap_tree(h: &LHome, dir: &str, count: usize) {
    for index in 0..count {
        h.write(&format!("{dir}/gap_{index:02}.py"), "# gap\n");
    }
}

/// `test_capture_directory_touch_folds_gaps_at_limit_with_exact_summary`.
#[test]
fn capture_directory_touch_folds_gaps_at_limit_with_exact_summary() {
    let h = LHome::new("dom-fold");
    gap_tree(&h, "src", 18);
    h.git_init();
    let lines: Vec<String> = h.ok(&["domain", "capture", "--touches", "src"]).out.lines().skip(1).map(str::to_string).collect();
    let mut expected: Vec<String> = (0..15).map(|index| format!("  src/gap_{index:02}.py")).collect();
    expected.push("  … 외 3개 (총 18개) — 디렉토리 src".into());
    assert_eq!(lines, expected);
}

/// `test_capture_all_gaps_shows_complete_directory_expansion`.
#[test]
fn capture_all_gaps_shows_complete_directory_expansion() {
    let h = LHome::new("dom-allgaps");
    gap_tree(&h, "src", 17);
    h.git_init();
    let lines: Vec<String> = h.ok(&["domain", "capture", "--touches", "src", "--all-gaps"]).out.lines().skip(1).map(str::to_string).collect();
    assert_eq!(lines, (0..17).map(|index| format!("  src/gap_{index:02}.py")).collect::<Vec<_>>());
}

/// `test_capture_folds_only_large_directory_group_and_keeps_file_touches`.
#[test]
fn capture_folds_only_large_directory_group_and_keeps_file_touches() {
    let h = LHome::new("dom-mixed");
    gap_tree(&h, "bulk", 18);
    h.git_init();
    let lines: Vec<String> =
        h.ok(&["domain", "capture", "--touches", "bulk,loose/one.py,loose/two.py,loose/three.py"]).out.lines().skip(1).map(str::to_string).collect();
    let mut expected: Vec<String> = (0..15).map(|index| format!("  bulk/gap_{index:02}.py")).collect();
    expected.push("  … 외 3개 (총 18개) — 디렉토리 bulk".into());
    expected.extend(["  loose/one.py", "  loose/two.py", "  loose/three.py"].map(String::from));
    assert_eq!(lines, expected);
}

/// `test_capture_stale_page_marked`.
#[test]
fn capture_stale_page_marked() {
    let h = LHome::new("dom-cap-stale");
    h.write("src/analysis/x.py", "x\n");
    page(&h, "a.md", &format!("title: 스테일\ntype: concept\ncovers:\n  - src/analysis/**\n{STALE}"), "\nbody\n");
    h.git_init();
    assert!(h.ok(&["domain", "capture", "--touches", "src/analysis/x.py"]).out.contains("\n  ⚠ 스테일  ·  src/analysis/**\n"));
}

/// `test_capture_no_change_prints_none_message`.
#[test]
fn capture_no_change_prints_none_message() {
    let h = git_home("dom-cap-none");
    simple(&h, "a.md", "A", "src/a/**");
    assert_eq!(h.ok(&["domain", "capture", "--touches", "  ,  "]).out, "(채록할 domain 변화 없음)\n");
}

/// `test_capture_directory_leading_wildcard_is_affected_without_gap`.
#[test]
fn capture_directory_leading_wildcard_is_affected_without_gap() {
    let h = LHome::new("dom-wild");
    h.write("src/README.md", "# readme\n");
    page(&h, "readme.md", &format!("title: README 담당\ntype: concept\ncovers:\n  - '**/README.md'\n{FRESH}"), "\nbody\n");
    h.git_init();
    assert_eq!(h.ok(&["domain", "capture", "--touches", "src"]).out, format!("영향 페이지 (갱신 검토):\n{REPLACE_NOTE}    README 담당  ·  **/README.md\n"));
}

/// `test_capture_empty_directory_keeps_no_change_message`.
#[test]
fn capture_empty_directory_keeps_no_change_message() {
    let h = LHome::new("dom-empty");
    std::fs::create_dir_all(h.path("empty")).unwrap();
    h.git_init();
    assert_eq!(h.ok(&["domain", "capture", "--touches", "empty"]).out, "(채록할 domain 변화 없음)\n");
}

/// `test_capture_all_ignored_directory_keeps_no_change_message`.
#[test]
fn capture_all_ignored_directory_keeps_no_change_message() {
    let h = LHome::new("dom-ignored");
    h.write(".gitignore", "ignored/\n");
    h.write("ignored/only.tmp", "ignored\n");
    h.git_init();
    assert_eq!(h.ok(&["domain", "capture", "--touches", "ignored"]).out, "(채록할 domain 변화 없음)\n");
}

/// `test_capture_gap_only_omits_affected_section`·`test_capture_affected_only_omits_gap_section`.
#[test]
fn capture_sections_are_omitted_when_empty() {
    let h = git_home("dom-sections");
    simple(&h, "a.md", "A", "src/a/**");
    assert_eq!(h.ok(&["domain", "capture", "--touches", "src/unrelated/z.py"]).out, "coverage gap (후보 신규 페이지 — 담당 covers 없음):\n  src/unrelated/z.py\n");
    assert_eq!(h.ok(&["domain", "capture", "--touches", "src/a/x.py"]).out, format!("영향 페이지 (갱신 검토):\n{REPLACE_NOTE}    A  ·  src/a/**\n"));
}

/// `test_capture_tickets_aggregates_touches`·`dedups_aggregated_touches`·`blank_token_skipped`·`space_separated_nargs`·
/// `mixed_space_and_comma`.
#[test]
fn capture_tickets_aggregate_dedup_and_accept_both_separators() {
    let h = git_home("dom-tickets");
    simple(&h, "a.md", "A페이지", "src/a/**");
    simple(&h, "b.md", "B페이지", "src/b/**");
    simple(&h, "c.md", "C페이지", "src/c/**");
    ticket(&h, "T-1", r#"["src/a/x.py", "src/gap/z.py"]"#);
    ticket(&h, "T-2", r#"["src/b/y.py", "src/gap/z.py"]"#);
    ticket(&h, "T-3", r#"["src/c/z.py"]"#);
    let expected = format!(
        "영향 페이지 (갱신 검토):\n{REPLACE_NOTE}    A페이지  ·  src/a/**\n    B페이지  ·  src/b/**\n    C페이지  ·  src/c/**\ncoverage gap (후보 신규 페이지 — 담당 covers 없음):\n  src/gap/z.py\n"
    );
    for args in [&["T-1, , T-2,", "T-3"][..], &["T-1", "T-2", "T-3"], &["T-1,T-2", "T-3"]] {
        let mut argv = vec!["domain", "capture", "--tickets"];
        argv.extend(args);
        assert_eq!(h.ok(&argv).out, expected, "{args:?}");
    }
}

/// `test_capture_tickets_normalizes_pm_home_worktree_touches`.
#[test]
fn capture_tickets_normalizes_pm_home_worktree_touches() {
    let h = slot_home("dom-cap-slot");
    upstream_page(&h, "capture-coordinates.md", "Capture 좌표", "src/x.py");
    ticket(&h, "T-0473", &format!(r#"["{SLOT}/src/x.py"]"#));
    assert_eq!(h.ok(&["domain", "capture", "--tickets", "T-0473"]).out, format!("영향 페이지 (갱신 검토):\n{REPLACE_NOTE}    Capture 좌표  ·  src/x.py\n"));
}

/// `test_capture_upstream_touch_matching_self_page_warns_repin_once` — 측정 D07 꼴: 빈틈은 슬롯 상대 경로, 안내 줄은 한 번.
#[test]
fn capture_upstream_touch_matching_self_page_warns_repin_once() {
    let h = slot_home("dom-repin-note");
    simple(&h, "default-self.md", "기본 self 페이지", "src/x.py");
    ticket(&h, "T-0473", &format!(r#"["{SLOT}/src/x.py"]"#));
    let run = h.ok(&["domain", "capture", "--tickets", "T-0473"]);
    assert_eq!(run.out, "coverage gap (후보 신규 페이지 — 담당 covers 없음):\n  src/x.py\n");
    assert_eq!(run.err, "domain: touch 'src/x.py' covers 는 일치하나 repo 채널이 self — repin 검토\n");
}

/// `test_capture_tickets_bad_coordinate_warns_and_keeps_valid_paths` 바꿔 옮김 — 측정 D08 꼴은 엔진 오류(다른 동작 16).
#[test]
fn capture_tickets_bad_coordinate_is_engine_error() {
    let h = slot_home("dom-cap-bad");
    simple(&h, "valid.md", "Capture 생존", "src/valid.py");
    ticket(&h, "T-1", r#"["work/project_manager_2/src/bad.py"]"#);
    ticket(&h, "T-2", r#"["src/valid.py"]"#);
    let run = h.run(&["domain", "capture", "--tickets", "T-1", "T-2"]);
    assert_eq!((run.code, run.out.as_str()), (1, ""));
    assert!(run.err.starts_with("[엔진 오류] RepoCoordinateError: touch 'work/project_manager_2/src/bad.py' 좌표 정규화 실패 — "), "{}", run.err);
}

// ── capture-draft ──

fn draft_path(h: &LHome, slug: &str) -> std::path::PathBuf {
    h.path(&format!("{DOMAIN}/{slug}.draft.md"))
}

const DRAFT_TAIL: &str = "  status: draft (index 제외 — affected/lint/recall 안 보임).\n  promote(정식화·사람 손): frontmatter status:draft 제거 + 파일명 .draft.md→.md rename + git add.\n";

/// `test_capture_draft_cli_exit_code_success` — 성공 세 줄(경로는 이 OS 표시의 절대 경로), 날짜는 현지 날짜.
#[test]
fn capture_draft_cli_exit_code_success() {
    let h = LHome::new("dom-draft");
    let run = h.ok(&["domain", "capture-draft", "--title", "조사X", "--slug", "research-x"]);
    assert_eq!(run.out, format!("draft 생성: {}\n{DRAFT_TAIL}", draft_path(&h, "research-x").display()));
    assert!(std::fs::read_to_string(draft_path(&h, "research-x")).unwrap().contains("\nupdated: 2026-12-11\n"));
}

/// 초안 날짜는 현지 날짜(UTC+14 는 12-11, UTC−11 은 12-10).
#[test]
fn capture_draft_date_is_local_date() {
    for (offset, date) in [(KIRITIMATI, "2026-12-11"), (PAGO_PAGO, "2026-12-10")] {
        let h = LHome::new("dom-draft-tz");
        let run = h.run_with(&h.root, &["domain", "capture-draft", "--title", "Date Page"], &Fixed { at: MEASURED_AT, offset });
        assert_eq!(run.code, 0, "{run:?}");
        assert!(std::fs::read_to_string(draft_path(&h, "date-page")).unwrap().contains(&format!("\nupdated: {date}\n")));
    }
}

/// `test_capture_draft_covers_csv_parsed` — 다른 동작 18: `**` 로 시작하는 glob 은 따옴표.
#[test]
fn capture_draft_covers_csv_parsed() {
    let h = LHome::new("dom-draft-covers");
    h.ok(&["domain", "capture-draft", "--title", "C", "--slug", "c", "--covers", "src/a/** , src/b/** ,"]);
    let text = std::fs::read_to_string(draft_path(&h, "c")).unwrap();
    assert!(text.contains("covers: [src/a/**, src/b/**]") && !text.contains("TODO PM: covers"));
    h.ok(&["domain", "capture-draft", "--title", "D", "--slug", "d", "--covers", "**/x.py"]);
    assert!(std::fs::read_to_string(draft_path(&h, "d")).unwrap().contains("covers: ['**/x.py']"));
    // 따옴표 붙은 초안도 페이지 목록이 읽는다(Python 판은 YAML 이 깨져 멈춘다).
    assert_eq!(h.ok(&["domain", "list"]).out, "(domain 페이지 없음)\n");
}

/// `test_capture_draft_source_stdin`·`test_capture_draft_source_stdin_is_placeholder` — 표준 입력 파이프(실행 파일).
#[test]
fn capture_draft_source_stdin() {
    let h = LHome::new("dom-stdin");
    let run = h.run_bin(&["domain", "capture-draft", "--title", "Stdin Page", "--source", "-"], &[], Some("## 조사\r\n\r\nstdin 으로 들어온 조사 결과 prose.\n".as_bytes()));
    assert_eq!(run.code, 0, "{run:?}");
    let text = std::fs::read_to_string(draft_path(&h, "stdin-page")).unwrap();
    assert!(text.contains("### 조사\n\nstdin 으로 들어온 조사 결과 prose.\n") && text.contains("status: draft"), "{text}");
    assert!(text.contains("source: \"<!-- TODO PM: 출처 -->\""));
}

/// 다른 동작 20 — UTF-8 아닌 표준 입력은 rc 1 글, 쓰기 0.
#[test]
fn capture_draft_non_utf8_stdin_is_reported() {
    let h = LHome::new("dom-stdin-bad");
    let run = h.run_bin(&["domain", "capture-draft", "--title", "Bad", "--source", "-"], &[], Some(b"\xff\n"));
    assert_eq!(run.code, 1);
    assert_eq!(run.err, "domain: capture-draft 실패 — source 읽기/쓰기 오류: 'utf-8' codec can't decode byte 0xff in position 0: invalid start byte\n");
    assert!(!draft_path(&h, "bad").exists());
}

/// `test_capture_draft_missing_source_file_errors` — 측정 D15·D20 꼴.
#[test]
fn capture_draft_missing_source_file_errors() {
    let h = LHome::new("dom-src-miss");
    let missing = h.tmp.0.join("does-not-exist.txt");
    let run = h.run(&["domain", "capture-draft", "--title", "X", "--slug", "x", "--source", missing.to_str().unwrap()]);
    assert_eq!(run.code, 1);
    // 기대 글은 같은 실패를 표준 라이브러리로 일으켜 제품과 같은 함수로 글로 바꾼다(Linux `[Errno 2]`, Windows `[WinError 2]`).
    let cause = pm_infra::fs::FsError::io(std::fs::File::open(&missing).unwrap_err(), &missing);
    assert_eq!(run.err, format!("domain: capture-draft 실패 — source 읽기/쓰기 오류: {cause}\n"));
    assert!(!draft_path(&h, "x").exists());
    h.write_bytes("bad.md", b"\xff\n");
    let run = h.run(&["domain", "capture-draft", "--title", "X", "--slug", "x", "--source", "bad.md"]);
    assert_eq!(run.err, "domain: capture-draft 실패 — source 읽기/쓰기 오류: 'utf-8' codec can't decode byte 0xff in position 0: invalid start byte\n");
}

/// 측정 D22 — 홈 안 출처(현재 폴더 기준 상대 경로)는 홈 기준 `/` 경로로 적는다.
#[test]
fn capture_draft_source_in_home_is_relative() {
    let h = LHome::new("dom-src-home");
    h.write("docs/guide.md", "# g\n");
    let source = ["docs", "guide.md"].iter().collect::<std::path::PathBuf>();
    h.ok(&["domain", "capture-draft", "--title", "In Home", "--source", source.to_str().unwrap()]);
    let text = std::fs::read_to_string(draft_path(&h, "in-home")).unwrap();
    assert!(text.contains("source: \"docs/guide.md\"") && text.contains("# g"), "{text}");
}

/// 다른 동작 17 — `--slug` 는 ADR slug 규칙(rc 2, 쓰기 0), 있는 초안은 덮어쓰지 않는다(rc 1 `File exists`).
#[test]
fn capture_draft_slug_rule_and_no_overwrite() {
    let h = LHome::new("dom-slug");
    let before = h.tree();
    for slug in ["../escape", "Bad", h.tmp.0.join("abs").to_str().unwrap()] {
        let run = h.run(&["domain", "capture-draft", "--title", "X", "--slug", slug]);
        assert_eq!((run.code, run.out.as_str()), (2, ""), "{slug}");
        assert!(run.err.starts_with(&format!("[중단] slug '{slug}' 형식 어긋남 — ")), "{}", run.err);
    }
    assert_eq!(h.tree(), before);
    h.write(&format!("{DOMAIN}/dup.draft.md"), "기존 초안\n");
    let run = h.run(&["domain", "capture-draft", "--title", "Dup", "--slug", "dup"]);
    assert_eq!(run.code, 1);
    let dup = draft_path(&h, "dup");
    let exists = std::fs::OpenOptions::new().write(true).create_new(true).open(&dup).unwrap_err();
    assert_eq!(run.err, format!("domain: capture-draft 실패 — source 읽기/쓰기 오류: {}\n", pm_infra::fs::FsError::io(exists, &dup)));
    assert_eq!(std::fs::read_to_string(draft_path(&h, "dup")).unwrap(), "기존 초안\n");
}

/// 다른 동작 29 — 준 `--slug` 는 빈 글이어도 검사한다(rc 2, 쓰기 0). Python 은 빈 글을 지정하지 않은 것으로 읽어 제목에서 얻은
/// 이름으로 쓴다.
#[test]
fn capture_draft_empty_slug_is_rejected() {
    let h = LHome::new("dom-slug-empty");
    let before = h.tree();
    let run = h.run(&["domain", "capture-draft", "--title", "Draft Y", "--slug", ""]);
    assert_eq!((run.code, run.out.as_str()), (2, ""), "{}", run.err);
    assert_eq!(run.err, "[중단] slug 빈 값(공백 포함) — `NNNN-<slug>.md` 파일명 컴포넌트 필수\n");
    assert_eq!(h.tree(), before);
}

/// 다른 동작 28 — 끝 줄바꿈 하나가 붙은 slug 는 형식 어긋남(rc 2, 쓰기 0). Python 은 이름에 줄바꿈이 든 초안을 쓴다.
#[test]
fn capture_draft_trailing_newline_slug_is_rejected() {
    let h = LHome::new("dom-slug-lf");
    let before = h.tree();
    let run = h.run(&["domain", "capture-draft", "--title", "Draft X", "--slug", "zz\n"]);
    assert_eq!((run.code, run.out.as_str()), (2, ""), "{}", run.err);
    assert!(run.err.starts_with("[중단] slug 'zz\n' 형식 어긋남 — "), "{}", run.err);
    assert_eq!(h.tree(), before);
}

// ── lint ──

/// `test_lint_clean_prints_ok`·`test_lint_orphan_inlink_by_title_counts`·`test_lint_empty_domain_is_clean`.
#[test]
fn lint_clean_prints_ok() {
    let h = LHome::new("dom-lint-ok");
    assert_eq!(h.ok(&["domain", "lint"]).out, "✓ domain freshness 양호\n");
    page(&h, "alpha.md", "title: 알파\ntype: concept", "\n[[베타]] 를 title 로 가리킨다.\n");
    page(&h, "beta.md", "title: 베타\ntype: concept", "\n[[alpha]] 로 돌아간다.\n");
    assert_eq!(h.ok(&["domain", "lint"]).out, "✓ domain freshness 양호\n");
}

fn lint_out(h: &LHome) -> String {
    h.ok(&["domain", "lint"]).out
}

/// `test_lint_detects_orphan`·`self_reference_does_not_save_from_orphan`·`title_self_reference_does_not_save_from_orphan`.
#[test]
fn lint_detects_orphan() {
    let h = LHome::new("dom-orphan");
    page(&h, "hub.md", "title: 허브\ntype: concept", "\n혼자 있다.\n");
    page(&h, "island.md", "title: 외딴섬\ntype: concept", "\n[[hub]] 를 가리킨다.\n");
    let out = lint_out(&h);
    assert!(out.starts_with("  orphan  ·  외딴섬  ·  ") && !out.contains("허브"), "{out}");
    let h = LHome::new("dom-orphan-self");
    page(&h, "solo.md", "title: 솔로\ntype: concept", "\n나는 [[solo]] 다. [[peer]] 도 본다.\n");
    page(&h, "alpha.md", "title: 알파\ntype: concept", "\n나는 [[알파]] 다. [[peer]] 도.\n");
    page(&h, "peer.md", "title: 피어\ntype: concept", "\n독립.\n");
    let out = lint_out(&h);
    assert!(out.contains("orphan  ·  솔로") && out.contains("orphan  ·  알파") && !out.contains("피어"), "{out}");
}

/// `test_lint_single_page_skips_orphan` — 페이지가 둘이 되면 다시 판정한다.
#[test]
fn lint_single_page_skips_orphan() {
    let h = LHome::new("dom-single");
    page(&h, "solo.md", "title: 솔로\ntype: concept", "\n혼자 있는 첫 페이지.\n");
    assert_eq!(lint_out(&h), "✓ domain freshness 양호\n");
    page(&h, "second.md", "title: 둘째\ntype: concept", "\n나도 혼자.\n");
    assert!(lint_out(&h).contains("orphan"));
}

/// `test_lint_detects_oversized` 바꿔 옮김 — 상한 바꿔 끼우기 대신 상한(200)을 넘는 본문.
#[test]
fn lint_detects_oversized() {
    let h = LHome::new("dom-big");
    let body = format!("\n{}\n[[other]]\n", (0..210).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n"));
    page(&h, "big.md", "title: 큰페이지\ntype: concept", &body);
    page(&h, "other.md", "title: 기타\ntype: concept", "\n[[big]]\n");
    let out = lint_out(&h);
    assert!(out.starts_with("  oversized  ·  큰페이지  ·  ") && !out.contains("기타"), "{out}");
}

/// `test_lint_detects_session_change_blockquote`.
#[test]
fn lint_detects_session_change_blockquote() {
    let h = LHome::new("dom-history");
    page(&h, "adapter.md", "title: 어댑터\ntype: concept", "\n지금의 구성은 이렇다. [[peer]]\n\n> **2026-07-26 (PM 12차) delta ([[T-0467]]):** 타임아웃 기본값을 올렸다.\n");
    page(&h, "peer.md", "title: 피어\ntype: concept", "\n[[adapter]] 를 본다.\n");
    let out = lint_out(&h);
    assert!(out.starts_with("  history  ·  어댑터  ·  ") && out.contains("log/ADR") && !out.contains("피어"), "{out}");
}

/// `test_lint_detects_stale_finding` — 실제 커밋 날짜로 낡음.
#[test]
fn lint_detects_stale_finding() {
    let h = LHome::new("dom-lint-stale");
    h.write("src/x/a.py", "x\n");
    page(&h, "stale.md", &format!("title: 낡음\ntype: concept\ncovers:\n  - src/x/**\n{STALE}"), "\n[[peer]]\n");
    page(&h, "peer.md", "title: 동료\ntype: concept", "\n[[stale]]\n");
    h.git_init();
    let out = lint_out(&h);
    assert!(out.starts_with("  stale  ·  낡음  ·  ") && !out.contains("동료"), "{out}");
}

/// 다른 동작 27 — PM 홈이 git 저장소가 아니면 covers 가 있는 페이지의 낡음 판정을 얻지 못해 엔진 오류다(Python 은 rc 0 으로
/// 표시 없는 줄을 찍는다). 판정을 얻지 못한 것을 "낡지 않음" 으로 찍지 않는다. capture 는 영향 절 머리를 찍은 뒤 첫 페이지에서 멈춘다.
#[test]
fn non_git_home_with_covers_is_engine_error() {
    let h = LHome::new("dom-nongit");
    std::fs::remove_dir_all(h.path(".git")).unwrap();
    simple(&h, "alpha.md", "알파", "src/alpha.py");
    let before = h.tree();
    let list: &[&str] = &["domain", "list"];
    let affected: &[&str] = &["domain", "affected", "--touches", "src/alpha.py"];
    let capture: &[&str] = &["domain", "capture", "--touches", "src/alpha.py"];
    for (args, stdout_head) in [(list, ""), (affected, ""), (capture, "영향 페이지 (갱신 검토):\n")] {
        let run = h.run(args);
        assert_eq!(run.code, 1, "{args:?} {}", run.err);
        assert!(run.out.starts_with(stdout_head) && !run.out.contains("알파"), "{args:?} {}", run.out);
        assert!(run.err.starts_with("[엔진 오류] DocGitError: "), "{args:?} {}", run.err);
    }
    assert_eq!(h.tree(), before);
}

/// 페이지 열거 오류(닫히지 않은 머리말)는 엔진 오류다(빈 목록으로 읽지 않는다).
#[test]
fn broken_page_is_engine_error_for_every_subcommand() {
    let h = LHome::new("dom-broken");
    h.write(&format!("{DOMAIN}/broken.md"), "---\ntitle: x\n본문(닫힘 없음)\n");
    for args in [&["domain", "list"][..], &["domain", "affected", "--touches", "a"], &["domain", "capture", "--touches", "a"], &["domain", "lint"]] {
        let run = h.run(args);
        assert_eq!((run.code, run.out.as_str()), (1, ""), "{args:?}");
        assert!(run.err.starts_with("[엔진 오류] DomainPageEnumerationError: "), "{args:?} {}", run.err);
    }
}

// ── 모듈 문서 ──

fn module_page(h: &LHome, name: &str, covers: &str) {
    page(h, name, &format!("title: {name}\ntype: module\nrepo: project_manager\ncovers: [{covers}]\n{FRESH}"), &format!("\n[[{}]]\n", if name == "one.md" { "two" } else { "one" }));
}

/// 모듈 문서의 문제와 겹침은 종료 1 이다. 그 밖의 지적만 있으면 0 이고, 파일 목록을 얻지 못한 저장소는 확인하지 못했다고만 알린다.
#[test]
fn lint_refuses_broken_module_documents() {
    let h = slot_home("dom-lint-module");
    let slot = h.path(SLOT);
    h.write(&format!("{SLOT}/src/a.rs"), "a\n");
    h.write(".project_manager/areas.md", "| repo | prefix | git | verify | owner | base | protected | area_owner | ci | ask | release |\n|---|---|---|---|---|---|---|---|---|---|---|\n| project_manager |  |  | none |  | main |  |  |\n");
    common::git(&h.tmp, &slot, &["add", "-A"]);
    common::git(&h.tmp, &slot, &["commit", "-q", "-m", "a"]);
    let bare = h.path(".repos/project_manager.git");
    common::git(&h.tmp, &h.path("."), &["clone", "-q", "--bare", &slot.display().to_string(), &bare.display().to_string()]);
    module_page(&h, "one.md", "src/**");
    module_page(&h, "two.md", "docs/**");
    let lint = |h: &LHome| {
        let run = h.run(&["domain", "lint"]);
        (run.code, run.out + &run.err)
    };
    let (code, out) = lint(&h);
    assert_eq!(code, 0, "{out}");
    module_page(&h, "two.md", "src/a.rs");
    let (code, out) = lint(&h);
    assert!(code == 1 && out.contains("src/a.rs") && out.contains("one.md") && out.contains("two.md"), "{code} {out}");
    module_page(&h, "two.md", "");
    let (code, out) = lint(&h);
    assert!(code == 1 && out.contains("two.md"), "{code} {out}");
    // 등록한 저장소가 아직 없으면 겹침을 파일로 확인할 수 없다.
    module_page(&h, "two.md", "src/a.rs");
    std::fs::rename(&bare, h.path("moved.git")).unwrap();
    let (code, out) = lint(&h);
    assert!(code == 0 && out.contains("module-unchecked"), "{code} {out}");
}
