//! tier·design·tier-signals 시험 — Python `test_tier_signals.py` 의 docs-only 몫을 옮겼다(도구 모듈·공유 코드 신호는 지웠다). `test_ticket_rounds.py` 의
//! `round_roles_match_the_delegate_round_role_authority` 는 `pm-infra` `delegate_records` 단위 시험이다.
//!
//! Python 은 소유 파일 열거(`list_owned`)를 대역으로 바꿔 넣는다. Rust 판은 그 열거가 git(`ls-files --cached --others
//! --exclude-standard`)이라 같은 입력을 실제 git 저장소로 만든다: 소유 = 추적하거나 무시되지 않은 파일, 소유 아님 = `.gitignore`,
//! 열거 실패 = git 저장소가 아닌 폴더. 신호 함수는 실제 git 으로 직접 부르고, 명령 시험은 실제 실행 파일을 돌린다.

use crate::common;

use common::{engine_env, null_out, s, seq, Home, Tmp};
use pm_infra::git::RealGit;
use pm_pycompat::pyyaml::Value;
use std::path::Path;

fn git_repo(tmp: &Tmp, root: &Path) {
    common::git(tmp, root, &["init", "-q"]);
    common::git(tmp, root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    common::git(tmp, root, &["add", "-A"]);
    common::git(tmp, root, &["commit", "-qm", "fixture"]);
}

/// 저장소 뿌리에 문서 아닌 파일 하나를 두고 커밋한다.
fn code_tree(tmp: &Tmp, root: &Path) {
    std::fs::write(root.join("main.rs"), "fn main() {}\n").unwrap();
    git_repo(tmp, root);
}

fn docs_only(tmp: &Tmp, touches: &[&str]) -> Result<bool, pm_core::exit::EngineError> {
    let env = engine_env(tmp);
    let git = RealGit::new(&env).unwrap();
    let touches: Vec<String> = touches.iter().map(|touch| touch.to_string()).collect();
    pm_infra::tier_signals::docs_only(&git, &null_out(), &tmp.0, &touches)
}

#[test]
fn docs_only_accepts_cards_wiki_readme_and_changelog() {
    let tmp = Tmp::new("tier");
    code_tree(&tmp, &tmp.0);
    let docs = [
        ".claude/skills/pm-foo/SKILL.md",
        ".claude/agents/developer.md",
        ".codex/agents/developer.toml",
        ".project_manager/wiki/guide.md",
        "AGENTS.md",
        "README.md",
        "docs/CHANGELOG.md",
    ];
    assert!(docs_only(&tmp, &docs).unwrap());
    let mut with_code = docs.to_vec();
    with_code.push("pyproject.toml");
    assert!(!docs_only(&tmp, &with_code).unwrap());
    assert!(!docs_only(&tmp, &[]).unwrap());
}

#[test]
fn docs_only_expands_skill_directory_touch_like_t0678() {
    let tmp = Tmp::new("tier");
    let skill = tmp.0.join(".claude/skills/pm-example/SKILL.md");
    std::fs::create_dir_all(skill.parent().unwrap()).unwrap();
    std::fs::write(&skill, "# skill\n").unwrap();
    git_repo(&tmp, &tmp.0);
    assert!(docs_only(&tmp, &[".claude/skills/"]).unwrap());
}

#[test]
fn docs_only_unresolved_directory_cannot_false_safe_yes() {
    // 펼 폴더가 있을 때 소유 파일 열거 실패(git 저장소가 아닌 폴더)는 전파한다 — "no" 로 접지 않는다.
    let tmp = Tmp::new("tier");
    std::fs::create_dir_all(tmp.0.join(".claude/skills")).unwrap();
    assert!(docs_only(&tmp, &[".claude/skills/"]).is_err());
}

/// 폴더 touch 가 없으면 소유 파일을 열거하지 않는다 — git 저장소가 아닌 폴더에서도 파일 touch 만으로 판정한다.
#[test]
fn docs_only_file_touches_need_no_listing() {
    let tmp = Tmp::new("tier");
    assert!(docs_only(&tmp, &["README.md"]).unwrap());
    assert!(!docs_only(&tmp, &["README.md", "main.rs"]).unwrap());
}

/// 홈 뿌리를 git 저장소로 두고 touches 를 가진 티켓을 둔 인라인 홈.
fn signals_home(touches: &[&str]) -> Home {
    let h = Home::inline("tier-cli", None);
    let fm = common::map(vec![("id", s("T-0677")), ("title", s("t")), ("status", s("claimed")), ("touches", seq(touches))]);
    h.put("T-0677", "claimed", &fm, "# T-0677\n");
    code_tree(&h.tmp, &h.root);
    h
}

#[test]
fn tier_signals_cli_is_advisory_rc_zero() {
    let h = signals_home(&["main.rs"]);
    let run = h.pm(&["tier-signals", "T-0677"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.out.ends_with("\ntier signals T-0677 (advisory; PM confirms tier)\n  docs-only: no\n"), "{run:?}");
}

/// touches 가 `.` 뿐인 티켓은 패닉 없이 `docs-only: no`, 종료 0 이다.
#[test]
fn tier_signals_dot_touch_is_not_docs_only() {
    let h = signals_home(&["."]);
    let run = h.pm(&["tier-signals", "T-0677"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.out.ends_with("\ntier signals T-0677 (advisory; PM confirms tier)\n  docs-only: no\n"), "{run:?}");
}

// ── 설계 민감도 표의 명령 단위 확인(Python 시험 대응 밖) ─────────────────

#[test]
fn tier_signals_missing_ticket_is_rc_one() {
    let h = signals_home(&[]);
    let run = h.pm(&["tier-signals", "T-0999"]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.err.contains("ticket not found: T-0999"), "{}", run.err);
    assert_eq!(h.pm(&["show", "T-0999"]).code, 2, "show 의 없는 티켓은 2 다(다른 갈래)");
}

#[test]
fn design_on_a_draft_writes_without_dashboard_or_sync() {
    let h = Home::board_git("design-draft", Some("me"), true);
    let drafts = h.tickets().join(".drafts");
    std::fs::create_dir_all(&drafts).unwrap();
    let fm = common::map(vec![("id", s("T-0001")), ("title", s("t")), ("status", s("draft")), ("design", Value::Null)]);
    common::dump(&drafts.join("T-0001-t.md"), &fm, "# T-0001\n");
    let head = h.git(&h.board_root, &["rev-parse", "HEAD"]);
    let run = h.pm(&["design", "T-0001", "n/a"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.out.contains("local draft"), "{}", run.out);
    assert_eq!(common::load(&drafts.join("T-0001-t.md")).0.get("design"), Some(&s("n/a")));
    assert_eq!(h.git(&h.board_root, &["rev-parse", "HEAD"]), head, "draft 의 design 이 board git 동기를 불렀다");
    assert!(!h.pm_dir().join("wiki/board.md").exists(), "draft 의 design 이 대시보드를 썼다");
}

#[test]
fn tier_and_design_commit_the_ticket_on_a_board_git_home() {
    let h = Home::board_git("tier-design", Some("me"), true);
    let fm = common::map(vec![("id", s("T-0001")), ("title", s("t")), ("status", s("open")), ("claimed_by", Value::Null)]);
    h.put("T-0001", "open", &fm, "# T-0001\n");
    h.git(&h.board_root, &["add", "-A"]);
    h.git(&h.board_root, &["commit", "-qm", "seed"]);
    h.git(&h.board_root, &["push", "-q"]);
    let run = h.pm(&["tier", "T-0001", "hard"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(h.git(&h.board_root, &["log", "-1", "--format=%s"]).trim(), "tier T-0001 hard");
    let bad = h.pm(&["tier", "T-0001", "huge"]);
    assert_eq!(bad.code, 1);
    assert!(bad.err.starts_with("cannot tier: 'huge'"), "{}", bad.err);
    let run = h.pm(&["design", "T-0001", "n/a"]);
    assert_eq!(run.code, 0, "{run:?}");
    let (fm, _) = common::load(&h.at("T-0001", "open"));
    assert_eq!((fm.get("tier"), fm.get("design")), (Some(&s("hard")), Some(&s("n/a"))));
    assert_eq!(h.git(&h.remote(), &["log", "-1", "--format=%s", "main"]).trim(), "design T-0001 n/a");
}
