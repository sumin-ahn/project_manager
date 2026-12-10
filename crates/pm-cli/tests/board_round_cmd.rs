//! tier·design·tier-signals 시험 — Python `test_tier_signals.py`(11)를 옮겼다. `test_ticket_rounds.py` 의
//! `round_roles_match_the_delegate_round_role_authority` 는 `pm-infra` `delegate_records` 단위 시험이다.
//!
//! Python 은 소유 파일 열거(`list_owned`)를 대역으로 바꿔 넣는다. Rust 판은 그 열거가 git(`ls-files --cached --others
//! --exclude-standard`)이라 같은 입력을 실제 git 저장소로 만든다: 소유 = 추적하거나 무시되지 않은 파일, 소유 아님 = `.gitignore`,
//! 열거 실패 = git 저장소가 아닌 폴더. 신호 함수는 실제 git 으로 직접 부르고, 명령 시험은 실제 실행 파일을 돌린다.

mod common;

use common::{engine_env, null_out, s, seq, Home, Tmp};
use pm_infra::git::RealGit;
use pm_pycompat::pyyaml::Value;
use std::path::{Path, PathBuf};

fn git_repo(tmp: &Tmp, root: &Path) {
    common::git(tmp, root, &["init", "-q", "-b", "main"]);
    common::git(tmp, root, &["add", "-A"]);
    common::git(tmp, root, &["commit", "-qm", "fixture"]);
}

/// `_tool_tree` — `<뿌리>/.project_manager/tools` 의 Python 파일 다섯과 그 커밋.
fn tool_tree(tmp: &Tmp, root: &Path) -> PathBuf {
    let tools = root.join(".project_manager/tools");
    std::fs::create_dir_all(&tools).unwrap();
    for (name, text) in [
        ("shared.py", "VALUE = 1\n"),
        ("alpha.py", "import shared\n"),
        ("beta.py", "from shared import VALUE\n"),
        ("solo.py", "VALUE = 2\n"),
        ("test_solo.py", "import solo\n"),
    ] {
        std::fs::write(tools.join(name), text).unwrap();
    }
    git_repo(tmp, root);
    tools
}

fn signals(tmp: &Tmp, touches: &[&str], tools: &Path) -> Result<pm_core::ticket_rules::TierSignals, pm_core::exit::EngineError> {
    let env = engine_env(tmp);
    let git = RealGit::new(&env).unwrap();
    let touches: Vec<String> = touches.iter().map(|touch| touch.to_string()).collect();
    pm_infra::tier_signals::tier_signals(&git, &null_out(), &touches, tools)
}

/// tools 아래 전체를 touches 로 두면 신호의 공용 코드 칸이 `_shared_tool_code` 전체다.
fn shared_code(tmp: &Tmp, tools: &Path) -> Vec<String> {
    signals(tmp, &[".project_manager/tools"], tools).unwrap().shared_code
}

#[test]
fn tier_signals_tool_module_boundary_one_and_two() {
    let tmp = Tmp::new("tier");
    let tools = tool_tree(&tmp, &tmp.0);
    let one = signals(&tmp, &[".project_manager/tools/alpha.py"], &tools).unwrap();
    let two = signals(&tmp, &[".project_manager/tools/alpha.py", ".project_manager/tools/beta.py", ".project_manager/tools/test_helper.py"], &tools).unwrap();
    assert_eq!(one.tool_modules.len(), 1);
    assert_eq!(two.tool_modules.len(), 2);
    assert!(!two.tool_modules.contains(&".project_manager/tools/test_helper.py".to_string()));
}

#[test]
fn shared_code_list_is_derived_from_current_import_statements() {
    let tmp = Tmp::new("tier");
    let tools = tool_tree(&tmp, &tmp.0);
    assert_eq!(shared_code(&tmp, &tools), [".project_manager/tools/shared.py"]);
    std::fs::write(tools.join("beta.py"), "from solo import VALUE\n").unwrap();
    assert!(shared_code(&tmp, &tools).is_empty());
}

#[test]
fn shared_scan_inventory_is_owned_function_not_disk_walk() {
    let tmp = Tmp::new("tier");
    let tools = tmp.0.join(".project_manager/tools");
    std::fs::create_dir_all(&tools).unwrap();
    std::fs::write(tools.join("owned.py"), "VALUE = 1\n").unwrap();
    std::fs::write(tools.join("alpha.py"), "import owned\nimport ignored\n").unwrap();
    std::fs::write(tools.join("beta.py"), "import owned\nimport ignored\n").unwrap();
    // 디스크에 있어도 소유 열거가 내지 않는 파일(무시 파일)은 훑지 않는다.
    std::fs::write(tools.join("ignored.py"), "VALUE = 2\n").unwrap();
    std::fs::write(tmp.0.join(".gitignore"), ".project_manager/tools/ignored.py\n").unwrap();
    git_repo(&tmp, &tmp.0);
    assert_eq!(shared_code(&tmp, &tools), [".project_manager/tools/owned.py"]);
    let source = include_str!("../../pm-infra/src/tier_signals.rs");
    let body = source.split("fn shared_tool_code").nth(1).unwrap().split("\npub fn ").next().unwrap();
    assert!(!body.contains("read_dir") && !body.contains("walk"), "공용 코드 훑기가 디스크를 걷는다");
}

#[test]
fn real_file_lock_is_shared_via_literal_dynamic_loads() {
    // 이 작업 트리의 Python 엔진(읽기만). Python 시험과 같은 입력이다.
    let tmp = Tmp::new("tier-real");
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().map(common::plain_path).unwrap();
    let mut env_pairs: Vec<(String, std::ffi::OsString)> = Vec::new();
    for name in ["PATH", "PATHEXT", "SYSTEMROOT", "SystemRoot", "TEMP", "TMP"] {
        if let Some(value) = std::env::var_os(name) {
            env_pairs.push((name.into(), value));
        }
    }
    env_pairs.push(("GIT_CONFIG_GLOBAL".into(), tmp.gitconfig().into_os_string()));
    env_pairs.push(("GIT_CONFIG_NOSYSTEM".into(), "1".into()));
    let env = pm_infra::env::Env::from_pairs(env_pairs);
    let git = RealGit::new(&env).unwrap();
    let shared = pm_infra::tier_signals::tier_signals(&git, &null_out(), &[".project_manager/tools".to_string()], &repo.join(".project_manager/tools"))
        .unwrap()
        .shared_code;
    assert!(shared.contains(&".project_manager/tools/pm_engine/infra/fs.py".to_string()), "{shared:?}");
}

#[test]
fn tier_signals_marks_only_touched_shared_code() {
    let tmp = Tmp::new("tier");
    let tools = tool_tree(&tmp, &tmp.0);
    let result = signals(&tmp, &[".project_manager/tools/shared.py", ".project_manager/tools/solo.py"], &tools).unwrap();
    assert_eq!(result.shared_code, [".project_manager/tools/shared.py"]);
}

#[test]
fn tool_directory_touch_expands_to_owned_python_modules() {
    let tmp = Tmp::new("tier");
    let tools = tmp.0.join(".project_manager/tools");
    std::fs::create_dir_all(&tools).unwrap();
    for name in ["alpha.py", "beta.py", "test_helper.py"] {
        std::fs::write(tools.join(name), "VALUE = 1\n").unwrap();
    }
    git_repo(&tmp, &tmp.0);
    let result = signals(&tmp, &[".project_manager/tools/"], &tools).unwrap();
    assert_eq!(result.tool_modules, [".project_manager/tools/alpha.py", ".project_manager/tools/beta.py"]);
    assert!(result.h1());
}

#[test]
fn unresolved_tool_directory_uses_conservative_h1_default() {
    // 소유 파일 열거 실패(git 저장소가 아닌 폴더)는 전파한다 — 미해소 폴더로 접지 않는다.
    let tmp = Tmp::new("tier");
    let tools = tmp.0.join(".project_manager/tools");
    std::fs::create_dir_all(&tools).unwrap();
    let result = signals(&tmp, &[".project_manager/tools/"], &tools);
    assert!(result.is_err(), "{result:?}");
}

#[test]
fn docs_only_accepts_cards_wiki_readme_and_changelog() {
    let tmp = Tmp::new("tier");
    let tools = tool_tree(&tmp, &tmp.0);
    let docs = [
        ".claude/skills/pm-foo/SKILL.md",
        ".claude/agents/developer.md",
        ".codex/agents/developer.toml",
        ".project_manager/wiki/guide.md",
        "AGENTS.md",
        "README.md",
        "docs/CHANGELOG.md",
    ];
    assert!(signals(&tmp, &docs, &tools).unwrap().docs_only);
    let mut with_code = docs.to_vec();
    with_code.push("pyproject.toml");
    assert!(!signals(&tmp, &with_code, &tools).unwrap().docs_only);
    assert!(!signals(&tmp, &[], &tools).unwrap().docs_only);
}

#[test]
fn docs_only_expands_skill_directory_touch_like_t0678() {
    let tmp = Tmp::new("tier");
    let tools = tmp.0.join(".project_manager/tools");
    std::fs::create_dir_all(&tools).unwrap();
    let skill = tmp.0.join(".claude/skills/pm-example/SKILL.md");
    std::fs::create_dir_all(skill.parent().unwrap()).unwrap();
    std::fs::write(&skill, "# skill\n").unwrap();
    git_repo(&tmp, &tmp.0);
    assert!(signals(&tmp, &[".claude/skills/"], &tools).unwrap().docs_only);
}

#[test]
fn docs_only_unresolved_directory_cannot_false_safe_yes() {
    let tmp = Tmp::new("tier");
    let tools = tmp.0.join(".project_manager/tools");
    std::fs::create_dir_all(&tools).unwrap();
    assert!(signals(&tmp, &[".claude/skills/"], &tools).is_err());
}

/// 홈 뿌리를 git 저장소로 두고 tools 나무와 touches 를 가진 티켓을 둔 인라인 홈.
fn signals_home(touches: &[&str]) -> Home {
    let h = Home::inline("tier-cli", None);
    let fm = common::map(vec![("id", s("T-0677")), ("title", s("t")), ("status", s("claimed")), ("touches", seq(touches))]);
    h.put("T-0677", "claimed", &fm, "# T-0677\n");
    tool_tree(&h.tmp, &h.root);
    h
}

#[test]
fn tier_signals_cli_is_advisory_rc_zero() {
    let h = signals_home(&[".project_manager/tools/shared.py"]);
    let run = h.pm(&["tier-signals", "T-0677"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.out.contains("advisory") && run.out.contains("h1 tool modules: 1"), "{}", run.out);
    assert!(run.out.contains("h2 shared code: yes") && run.out.contains("docs-only: no"), "{}", run.out);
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
