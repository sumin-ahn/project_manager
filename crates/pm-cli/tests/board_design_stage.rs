//! 설계 단계 — Python `test_ticket_design_stage.py` 의 명령 시험(이름 그대로). 규칙 시험은 `pm_core::design_rules::tests`.
//!
//! 홈은 Python 픽스처와 같이 `identity.user=tester`, task `pm-1` 이 제품 폴더(`work/code_1`)를 보유하고, 출하 템플릿을 그대로 쓴다.

use crate::common;

use common::{dump, load, map, s, seq, Home};
use pm_pycompat::pyyaml::Value;
use std::path::{Path, PathBuf};

const TASK: &str = "pm-1";
const DESIGN_FILLED: &str = "## 설계\n- **경계 실측**: `board.py new --design bogus` 실행 → rc=1 · `[중단]` 메시지 확인.\n- **불변식**: 필드 부재 티켓의 claim 은 어떤 본문에서도 rc=0 이다.\n- **표면 상한**: 입력은 frontmatter 문자열 하나 — 상태 5종으로 유한.\n- **테스트 전략**: 4상태 × (절 충전·미충전) 을 claim rc 로 고정.\n\n";

fn template_text() -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.project_manager/wiki/tickets/_template.md")).unwrap()
}

/// 템플릿 본문의 `## 설계` 절(Python `_template_section`).
fn skeleton() -> String {
    let text = template_text();
    let rest = text.strip_prefix("---\n").unwrap();
    let body = &rest[rest.find("\n---\n").unwrap() + 5..];
    let start = body.find("## 설계").unwrap();
    match body[start + 1..].find("\n## ") {
        Some(end) => body[start..start + 1 + end + 1].to_string(),
        None => body[start..].to_string(),
    }
}

fn body(design_section: &str) -> String {
    format!(
        "# T-0001 — 실 제목\n\n## 목표\n티켓 라이프사이클에 설계 단계를 신설한다.\n\n## 인터페이스\n`design:` frontmatter 필드 + claim 검사.\n\n## 결정\nestimate=large 만 자동 required · 그 외 n/a.\n\n{design_section}## 완료 조건 (Definition of Done)\n- [ ] 검사 + 단위 테스트\n\n## 참고\n- 근거 사례 T-0587 부검\n\n## 메모\n"
    )
}

fn inline_board() -> Home {
    let home = Home::inline("design", Some("tester"));
    std::fs::write(home.tickets().join("_template.md"), template_text()).unwrap();
    home.product_slot("code", 1, TASK);
    home
}

fn board_git() -> Home {
    let home = Home::board_git("design-bg", Some("tester"), true);
    std::fs::write(home.tickets().join("_template.md"), template_text()).unwrap();
    home.git(&home.board_root, &["add", "-A"]);
    home.git(&home.board_root, &["commit", "-qm", "template"]);
    home.git(&home.board_root, &["push", "-q"]);
    home.product_slot("code", 1, TASK);
    home
}

fn new(home: &Home, estimate: &str, design: Option<&str>) -> common::Run {
    let mut args = vec!["new", "t", "--task", TASK, "--estimate", estimate];
    if let Some(design) = design {
        args.extend(["--design", design]);
    }
    home.pm(&args)
}

fn open_ticket(home: &Home) -> PathBuf {
    home.at("T-0001", "open")
}

fn draft_path(home: &Home) -> PathBuf {
    let dir = home.tickets().join(".drafts");
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    found.sort();
    found.remove(0)
}

fn seed_open(home: &Home, tid: &str, design: Option<&str>, body: &str, depends_on: &[&str]) -> PathBuf {
    let mut entries = vec![("id", s(tid)), ("title", s("seed")), ("status", s("open")), ("claimed_by", Value::Null), ("depends_on", seq(depends_on))];
    if let Some(design) = design {
        entries.push(("design", s(design)));
    }
    let path = home.tickets().join("open").join(format!("{tid}-seed.md"));
    dump(&path, &map(entries), body);
    path
}

fn claim(home: &Home) -> common::Run {
    home.pm(&["claim", "T-0001", "--task", TASK])
}

/// 묶음 기록 `C-<티켓>` 을 제품 브랜치 main·기준 main 으로 쓰고 티켓 머리말에 연결한다(Python `bind_product_cluster`).
fn bind_product_cluster(home: &Home, draft: &Path, tid: &str) {
    let cluster = format!("C-{tid}");
    let fm = map(vec![
        ("id", s(&cluster)),
        ("tickets", seq(&[tid])),
        ("base_branch", s("main")),
        ("branch", s("main")),
        ("spike", Value::Null),
        ("status", s("open")),
    ]);
    dump(&home.tickets().join(format!("clusters/{cluster}.md")), &fm, "\n");
    let (mut ticket, text) = load(draft);
    common::set(&mut ticket, "cluster", s(&cluster));
    dump(draft, &ticket, &text);
}

/// 돌려받은 architect 라운드(빈 양식이 아닌 본문).
fn collect_architect_round(home: &Home, tid: &str) {
    let path = home.tickets().join(format!("rounds/{tid}/01-architect.md"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("## 설계 (architect · {})\n\n인용·touches 를 실측 대조했다.\n", common::today_utc())).unwrap();
}

// ── new ─────────────────────────────────────────────────────────────────

#[test]
fn cmd_new_large_ticket_defaults_to_design_required() {
    let home = inline_board();
    assert_eq!(new(&home, "large", None).code, 0);
    assert_eq!(load(&open_ticket(&home)).0.get("design"), Some(&s("required")));
}

#[test]
fn cmd_new_small_medium_default_to_na() {
    for estimate in ["small", "medium"] {
        let home = inline_board();
        assert_eq!(new(&home, estimate, None).code, 0);
        assert_eq!(load(&open_ticket(&home)).0.get("design"), Some(&s("n/a")), "{estimate}");
    }
}

#[test]
fn cmd_new_honors_explicit_design() {
    let home = inline_board();
    assert_eq!(new(&home, "small", Some("required")).code, 0);
    assert_eq!(load(&open_ticket(&home)).0.get("design"), Some(&s("required")));
}

#[test]
fn cmd_new_rejects_invalid_design_before_writing() {
    let home = inline_board();
    let result = new(&home, "small", Some("requried"));
    assert_eq!(result.code, 1);
    assert!(result.err.contains("[중단]"));
    assert!(home.find("T-0001", "open").is_none());
}

#[test]
fn cmd_new_body_includes_design_section() {
    let home = inline_board();
    assert_eq!(new(&home, "small", None).code, 0);
    assert!(load(&open_ticket(&home)).1.contains("## 설계"));
}

// ── claim(R2-09 명령) ───────────────────────────────────────────────────

#[test]
fn claim_blocked_when_design_required_and_section_unfilled() {
    let home = inline_board();
    seed_open(&home, "T-0001", Some("required"), &body(&skeleton()), &[]);
    let result = claim(&home);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("설계 단계 미완") && result.err.contains("경계 실측"), "{}", result.err);
    assert!(home.find("T-0001", "open").is_some() && home.find("T-0001", "claimed").is_none());
}

#[test]
fn claim_blocked_when_required_even_with_filled_section() {
    let home = inline_board();
    seed_open(&home, "T-0001", Some("required"), &body(DESIGN_FILLED), &[]);
    assert_eq!(claim(&home).code, 1);
}

#[test]
fn claim_passes_when_design_done() {
    let home = inline_board();
    seed_open(&home, "T-0001", Some("done"), &body(DESIGN_FILLED), &[]);
    assert_eq!(claim(&home).code, 0);
    assert!(home.find("T-0001", "claimed").is_some());
}

#[test]
fn claim_blocked_when_done_but_section_unfilled() {
    let home = inline_board();
    seed_open(&home, "T-0001", Some("done"), &body(&skeleton()), &[]);
    assert_eq!(claim(&home).code, 1);
}

#[test]
fn claim_blocked_when_design_uses_the_abolished_exemption() {
    let home = inline_board();
    seed_open(&home, "T-0001", Some("waived: 표면 없음"), &body(&skeleton()), &[]);
    assert_eq!(claim(&home).code, 1);
    assert!(home.find("T-0001", "open").is_some());
}

#[test]
fn claim_unaffected_when_design_na() {
    let home = inline_board();
    seed_open(&home, "T-0001", Some("n/a"), &body(&skeleton()), &[]);
    assert_eq!(claim(&home).code, 0);
}

#[test]
fn claim_legacy_ticket_without_design_field_passes() {
    let home = inline_board();
    seed_open(&home, "T-0001", None, "# T-0001 — 구티켓\n\n## 목표\n옛 본문.\n", &[]);
    assert_eq!(claim(&home).code, 0);
    assert!(home.find("T-0001", "claimed").is_some());
}

#[test]
fn claim_blocked_on_invalid_design_value() {
    let home = inline_board();
    seed_open(&home, "T-0001", Some("requried"), &body(DESIGN_FILLED), &[]);
    let result = claim(&home);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("인식 불가"), "{}", result.err);
}

/// 의존이 미완이면 설계 사유가 아니라 의존 사유로 거절된다.
#[test]
fn claim_check_runs_after_dependency_check() {
    let home = inline_board();
    seed_open(&home, "T-0002", Some("done"), &body(DESIGN_FILLED), &[]);
    seed_open(&home, "T-0001", Some("required"), &body(&skeleton()), &["T-0002"]);
    let result = claim(&home);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("T-0002") && !result.err.contains("설계 단계 미완"), "{}", result.err);
}

#[test]
fn claim_blocked_when_done_but_design_section_is_emptied() {
    let home = inline_board();
    seed_open(&home, "T-0001", Some("done"), &body("## 설계\n\n"), &[]);
    let result = claim(&home);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("설계 단계 미완") && result.err.contains("항목 부재"), "{}", result.err);
    assert!(home.find("T-0001", "open").is_some());
}

/// Python 은 해석기의 `design` 선택지와 도움말을 본다. Rust 는 `pm board --help` 에 보이고 해석되는지 본다.
#[test]
fn design_subcommand_is_registered_and_shown_in_help() {
    let home = inline_board();
    let help = home.pm(&["--help"]);
    assert_eq!(help.code, 0);
    assert!(help.out.contains("design"), "{}", help.out);
    let argv: Vec<std::ffi::OsString> = ["pm", "board", "design", "T-0001", "done"].iter().map(Into::into).collect();
    match pm_cli::cli::parse(argv).unwrap().command {
        pm_cli::cli::PmCommand::Board(command) => assert_eq!(command.name(), "design"),
        _ => panic!("board 명령이 아니다"),
    }
}

// ── promote(board git) ──────────────────────────────────────────────────

#[test]
fn promote_rejects_design_required_with_unfilled_section() {
    let home = board_git();
    assert_eq!(new(&home, "large", None).code, 0);
    let draft = draft_path(&home);
    let (fm, _) = load(&draft);
    assert_eq!(fm.get("design"), Some(&s("required")));
    dump(&draft, &fm, &body(&skeleton()));
    let result = home.pm(&["promote", "T-0001"]);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("design-pending"), "{}", result.err);
    assert!(draft.exists() && home.find("T-0001", "open").is_none());
}

#[test]
fn promote_rejects_design_required_even_when_section_is_filled() {
    let home = board_git();
    assert_eq!(new(&home, "large", None).code, 0);
    let draft = draft_path(&home);
    let (fm, _) = load(&draft);
    dump(&draft, &fm, &body(DESIGN_FILLED));
    let result = home.pm(&["promote", "T-0001"]);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("design-pending") && result.err.contains("done"), "{}", result.err);
    assert!(draft.exists() && home.find("T-0001", "open").is_none());
}

#[test]
fn promote_accepts_filled_design_section_with_done() {
    let home = board_git();
    assert_eq!(new(&home, "large", None).code, 0);
    let draft = draft_path(&home);
    let (mut fm, _) = load(&draft);
    common::set(&mut fm, "design", s("done"));
    dump(&draft, &fm, &body(DESIGN_FILLED));
    collect_architect_round(&home, "T-0001");
    bind_product_cluster(&home, &draft, "T-0001");
    let result = home.pm(&["promote", "T-0001"]);
    assert_eq!(result.code, 0, "{}", result.err);
    assert!(home.find("T-0001", "open").is_some());
}

#[test]
fn promote_unaffected_for_na_ticket_with_skeleton_design() {
    let home = board_git();
    assert_eq!(new(&home, "small", None).code, 0);
    let draft = draft_path(&home);
    let (fm, _) = load(&draft);
    assert_eq!(fm.get("design"), Some(&s("n/a")));
    dump(&draft, &fm, &body(&skeleton()));
    bind_product_cluster(&home, &draft, "T-0001");
    let result = home.pm(&["promote", "T-0001"]);
    assert_eq!(result.code, 0, "{}", result.err);
    assert!(home.find("T-0001", "open").is_some());
}

/// draft 의 `design: required` 를 `design <ID> done` 으로 올리면 promote 가 거부에서 통과로 바뀐다(설계 값 쓰기는 R2-09 명령).
#[test]
fn design_promotes_a_blocked_draft_so_promote_now_flips_from_reject_to_pass() {
    let home = board_git();
    assert_eq!(new(&home, "large", None).code, 0);
    let draft = draft_path(&home);
    let (fm, _) = load(&draft);
    dump(&draft, &fm, &body(DESIGN_FILLED));
    let first = home.pm(&["promote", "T-0001"]);
    assert_eq!(first.code, 1);
    assert!(first.err.contains("design-pending"));
    assert!(draft.exists());
    let set = home.pm(&["design", "T-0001", "done"]);
    assert_eq!(set.code, 0, "{}", set.err);
    assert!(set.out.contains("local draft; promote가 출하 소유"), "{}", set.out);
    assert_eq!(load(&draft).0.get("design"), Some(&s("done")));
    collect_architect_round(&home, "T-0001");
    bind_product_cluster(&home, &draft, "T-0001");
    let second = home.pm(&["promote", "T-0001"]);
    assert_eq!(second.code, 0, "{}", second.err);
    assert!(home.find("T-0001", "open").is_some() && !draft.exists());
}

#[test]
fn design_setter_refuses_the_abolished_exemption_value() {
    let home = board_git();
    assert_eq!(new(&home, "large", None).code, 0);
    let draft = draft_path(&home);
    let result = home.pm(&["design", "T-0001", "waived: 리뷰 상한 초과"]);
    assert_eq!(result.code, 1);
    assert!(result.err.contains("design 값 인식 불가"), "{}", result.err);
    assert_eq!(load(&draft).0.get("design"), Some(&s("required")));
}

#[test]
fn design_open_ticket_transition_syncs_to_board_git() {
    let home = board_git();
    assert_eq!(new(&home, "large", None).code, 0);
    let draft = draft_path(&home);
    let (mut fm, _) = load(&draft);
    common::set(&mut fm, "design", s("done"));
    dump(&draft, &fm, &body(DESIGN_FILLED));
    collect_architect_round(&home, "T-0001");
    bind_product_cluster(&home, &draft, "T-0001");
    assert_eq!(home.pm(&["promote", "T-0001"]).code, 0);
    assert_eq!(home.pm(&["design", "T-0001", "n/a"]).code, 0);
    let opened = home.at("T-0001", "open");
    assert_eq!(load(&opened).0.get("design"), Some(&s("n/a")));
    let name = opened.file_name().unwrap().to_string_lossy().into_owned();
    let remote = home.git(&home.remote(), &["show", &format!("main:tickets/open/{name}")]);
    assert!(remote.contains("\ndesign: n/a\n"), "{remote}");
}
