//! 실제 실행 파일 `pm import (--new|--into) …` 시험(R6-05 설계 4.1절·7장·8장·9장). 대상은 언제나 시험 임시 뿌리 안이고 PATH 는 가짜
//! 하네스와 git 만이다(`import_support`). 시험마다 옮긴 Python 시험 이름을 적는다. 설치 뒤 `pm update` 왕복은 R6-06 이 넘긴 시험이다.

use crate::common;
use crate::import_support;

use common::git;
use import_support::*;
use pm_core::install_rules::SESSION_REOPEN_NOTICE;
use std::path::Path;

const CLAUDE_TRUST: &str = "Claude Code permissions.allow 적용 조건 안내";
const CODEX_TRUST: &str = "2단계 trust 승인";
const LITE_MARKER: &str = "lite 진입";
const FULL_CLAUDE_MARKER: &str = "자동 로드되는 진입점";
const FULL_AGENTS_MARKER: &str = "harness-neutral 공통 코어";
const BOOTSTRAP_FILES: [&str; 11] = [
    "wiki/status.md",
    "wiki/status_done.md",
    "wiki/architecture.md",
    "wiki/README.md",
    "wiki/log/current.md",
    "wiki/decisions/README.md",
    "wiki/ideas/README.md",
    "wiki/specs/README.md",
    "wiki/raw/README.md",
    "wiki/tickets/README.md",
    "wiki/pm_role.local.md",
];
const BOOTSTRAP_DIRS: [&str; 7] =
    ["wiki/ideas", "wiki/log/archive", "wiki/tickets/open", "wiki/tickets/claimed", "wiki/tickets/done", "wiki/tickets/blocked", "wiki/tickets/discarded"];
const MODEL: &str = "ollama/qwen3.6:27b";

fn shown(path: &Path) -> String {
    path.display().to_string()
}

fn bootstrap_contract(home: &Path) {
    for relpath in BOOTSTRAP_FILES {
        assert!(rel(home, &format!(".project_manager/{relpath}")).is_file(), "{relpath}");
    }
    for relpath in BOOTSTRAP_DIRS {
        assert!(rel(home, &format!(".project_manager/{relpath}")).is_dir(), "{relpath}");
    }
}

/// 거절 — 종료 코드 1, 표준 오류에 `needle`, 대상 트리 그대로(없던 대상은 계속 없음).
fn refused(lab: &Lab, args: &[&str], target: &Path, needle: &str) -> String {
    let before = snapshot(target);
    let existed = target.exists();
    let run = lab.import(args);
    assert_eq!(run.code, 1, "{args:?}\n{}\n{}", run.out, run.err);
    assert!(run.err.contains(needle), "{args:?}: {}", run.err);
    assert!(!run.err.contains("Traceback") && !run.err.contains("panicked"), "{}", run.err);
    assert_eq!(target.exists(), existed, "{args:?}: 대상 존재가 바뀌었다");
    assert_eq!(snapshot(target), before, "{args:?}: 막는 조건에서 대상을 바꿨다");
    run.err
}

/// `--new` claude 한 번: 트리·`.git`·local.conf·pm_state·카드·기록·안내, 치환, git 상태, 그 뒤 `pm update` 가 할 일 없음.
/// Python `test_new_creates_tree_and_inits`, `test_new_substitutes_operational_placeholders`[claude], `test_new_project_name_applied`,
/// `test_local_conf_operational_values_synced`, `test_claude_import_prints_permissions_allow_trust_guidance`,
/// `test_non_codex_import_no_trust_guidance`, `test_install_says_to_reopen_sessions_once`(claude), `test_claude_import_satisfies_bootstrap_contract`,
/// `test_new_import_records_the_installed_harness`, `test_receipt_is_git_tracked_scope_not_per_clone`,
/// `test_import_claude_does_not_record_opencode_model`, `test_fill_manual_is_default_and_marks_todo`, `test_weight_default_is_full_no_lite_variants`,
/// `test_dry_run_claude_only_no_model_plan`(쓰기 쪽 같은 판정), `test_a_fresh_home_lists_no_work_folder`, `test_inline_default_unchanged`,
/// `test_new_claude_home_hides_engine_files_without_root_ignore_rules`(엔진 파일 부분, PC 전용 설정 파일은 7단계),
/// `test_fresh_clone_init_says_to_reopen_sessions_once`, R6-06 넘김 `test_fresh_clone_init_then_update_finishes`·
/// `test_import_then_update_roundtrip_does_not_oscillate`.
#[test]
fn new_claude_home_is_complete_and_update_has_nothing_to_do() {
    let lab = Lab::new("imp-new-claude");
    let home = lab.at("Banana");
    let run = lab.import(&["--new", &shown(&home), "--harness", "claude", "--name", "Banana Corp"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(home.join(".git").exists());
    for relpath in ["CLAUDE.md", ".claude/agents/developer.md", ".claude/agents/architect.md", CONF, ".project_manager/wiki/pm_state.md", ".project_manager/wiki/pm_role.md"] {
        assert!(rel(&home, relpath).is_file(), "{relpath}");
    }
    assert!(!rel(&home, ".project_manager/tools").exists(), "엔진 사본을 깔지 않는다(U1-A)");
    bootstrap_contract(&home);
    let claude_md = read(&home, "CLAUDE.md");
    assert!(claude_md.contains("Banana Corp") && operational_tokens(&claude_md).is_empty(), "{claude_md}");
    assert!(claude_md.contains(FULL_CLAUDE_MARKER) && !claude_md.contains(LITE_MARKER));
    assert!(claude_md.contains("TODO"), "자유서술 자리는 TODO 표시");
    assert!(!rel(&home, "CLAUDE.lite.md").exists());
    for relpath in [".claude/agents/developer.md", ".claude/skills/pm-bootstrap/SKILL.md"] {
        assert!(operational_tokens(&read(&home, relpath)).is_empty(), "{relpath}");
    }
    assert_eq!(conf_value(&home, "project.name").as_deref(), Some("Banana Corp"));
    assert_eq!(conf_value(&home, "test.cmd"), None);
    assert_eq!(conf_value(&home, "harness.opencode.pro_model"), None);
    assert_eq!(conf_value(&home, "upstream.path"), None, "upstream 기본값을 적지 않는다(U1-A)");
    assert_eq!(receipt_harnesses(&home), ["claude"]);
    let out = &run.out;
    assert!(out.lines().nth(1).unwrap().starts_with("  소스: pm ") && out.contains("에 든 출하 파일 (templates/claude_code)"), "{out}");
    assert!(out.contains(CLAUDE_TRUST) && out.contains("Ignoring N permissions.allow entries") && out.contains("전역 설정에 의존"));
    assert!(out.contains("첫 대화형 `claude` 세션에서 trust 다이얼로그를 수락하면 적용"));
    assert!(!out.contains(CODEX_TRUST) && !out.contains("hook trust"));
    assert_eq!(out.matches(SESSION_REOPEN_NOTICE).count(), 1, "{out}");
    assert!(!out.contains("opencode 모델") && !run.err.contains("(fail-soft)"));
    assert!(out.contains(&format!("✓ import 완료: {}", shown(&home))));
    assert!(!home.join(".gitmodules").exists() && !rel(&home, ".project_manager/board").exists());
    assert!(rel(&home, ".project_manager/wiki/tickets/_template.md").is_file());
    // 설치 기록은 git 이 추적하는 범위(무시 파일에 걸리지 않는다).
    let ignored = common::git_run(&lab.tmp, &home, &["check-ignore", "-q", RECEIPT]);
    assert_eq!(ignored.code, 1, "{RECEIPT} 가 git 무시 대상이다");
    // 대조군: clone 마다 따로인 local.conf 는 실제로 무시된다.
    assert_eq!(common::git_run(&lab.tmp, &home, &["check-ignore", "-q", CONF]).code, 0);
    // Python 판이 적던 `runtime.py` 는 쓰지 않는다(옮기지 않는 키).
    assert_eq!(conf_value(&home, "runtime.py"), None);
    // 설치가 하네스 설정 반영(R7-05)으로 PC 전용 설정 파일을 썼다(가짜 claude: 압축 지점 180,000 + 예약 33,000).
    assert_eq!(read(&home, ".claude/settings.local.json"), "{\n  \"autoCompactWindow\": 213000\n}\n");
    assert!(out.contains("  ✓ 하네스 설정 반영: .claude/settings.local.json autoCompactWindow (없음) → 213000\n"), "{out}");
    // 끝에 첫 커밋 하나를 만든다. PC 전용 파일은 들지 않고 남은 변경이 없다.
    assert_eq!(git(&lab.tmp, &home, &["log", "--format=%s"]), "PM 홈 시작\n");
    assert!(out.contains("✓ 첫 커밋: PM 홈 시작 (") && !out.contains("기준 커밋"), "{out}");
    assert_eq!(lab.status(&home), "", "PC 전용 파일·엔진 산출이 git 상태에 보인다");
    let tracked = git(&lab.tmp, &home, &["ls-files"]);
    assert!([RECEIPT, "CLAUDE.md", ".project_manager/engine.pin", ".project_manager/areas.md"].iter().all(|path| tracked.lines().any(|line| line == *path)), "{tracked}");
    assert!([CONF, ".claude/settings.local.json", ".project_manager/wiki/board.md"].iter().all(|path| !tracked.lines().any(|line| line == *path)), "{tracked}");
    let status = lab.pm(&home, &["config", "status", "--json"]);
    assert_eq!(status.code, 0, "{}", status.err);
    assert!(status.out.contains("\"slots\": []"), "{}", status.out);
    // R6-06 넘김: 설치 직후 갱신은 할 일이 없다. 설치가 엔진 소유 출하 파일의 해시까지 기록해(R6-03 표 6.1) 갱신은 설치 기록도 바꾸지
    // 않는다(추적 파일이라 바뀌면 clone 의 git 상태가 더러워진다).
    let before = snapshot(&home);
    let dry = lab.pm(&home, &["update", "--finish", "--dry-run"]);
    assert_eq!((dry.code, dry.out.as_str()), (0, format!("{}최신 — 변경 없음.\n", common::dry_kept_install_line(lab.root())).as_str()), "{}", dry.err);
    let update = lab.pm(&home, &["update", "--finish"]);
    assert_eq!(update.code, 0, "{}\n{}", update.out, update.err);
    let without_receipt = |tree: Vec<(String, Vec<u8>)>| tree.into_iter().filter(|(path, _)| !path.starts_with(".project_manager/.local")).collect::<Vec<_>>();
    let after_first = snapshot(&home);
    assert_eq!(without_receipt(after_first.clone()), without_receipt(before), "설치 뒤 갱신이 파일을 바꿨다(왕복이 흔들린다)");
    assert_eq!(lab.pm(&home, &["update", "--finish"]).code, 0);
    assert_eq!(without_receipt(snapshot(&home)), without_receipt(after_first.clone()), "두 번째 갱신이 파일을 바꿨다");
    // 같은 홈을 다른 폴더로 받아(clone) init 하면 카드를 그리고 다시 열기 알림은 한 번.
    let clone = lab.at("clone");
    git(&lab.tmp, lab.root(), &["clone", "-q", &shown(&home), &shown(&clone)]);
    assert!(!rel(&clone, CONF).exists(), "local.conf 는 clone 마다 따로다");
    let init = lab.pm(&clone, &["config", "init"]);
    assert_eq!(init.code, 0, "{}\n{}", init.out, init.err);
    assert_eq!(init.out.matches(SESSION_REOPEN_NOTICE).count(), 1, "{}", init.out);
    let updated = lab.pm(&clone, &["update", "--finish"]);
    assert_eq!(updated.code, 0, "{}\n{}", updated.out, updated.err);
}

/// codex·opencode `--new`: 트리, 신뢰 안내, 카드, 기록, 부트스트랩 계약, opencode 모델 TODO.
/// Python `test_codex_new_creates_tree_and_inits`, `test_codex_import_prints_trust_guidance`,
/// `test_non_claude_import_omits_permissions_allow_trust_guidance`(codex·opencode), `test_new_substitutes_operational_placeholders`[codex·opencode],
/// `test_opencode_import_satisfies_bootstrap_contract`, `test_opencode_only_install_draws_no_claude_cards`,
/// `test_import_todo_does_not_record_opencode_model`, `test_import_codex_declares_toml_render_entry`.
#[test]
fn new_codex_and_opencode_homes() {
    let lab = Lab::new("imp-new-codex");
    let codex = lab.at("codex");
    let run = lab.import(&["--new", &shown(&codex), "--harness", "codex", "--name", "Codex Proj"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    for relpath in ["AGENTS.md", ".codex/agents/developer.toml", ".codex/agents/architect.toml", ".codex/rules/default.rules", ".agents/skills/pm-adr/SKILL.md", CONF] {
        assert!(rel(&codex, relpath).is_file(), "{relpath}");
    }
    assert!(!codex.join("CLAUDE.md").exists());
    assert!(rel(&codex, ".project_manager/wiki/pm_state.md").is_file() && codex.join(".git").exists());
    assert!(run.out.contains(CODEX_TRUST) && run.out.contains("hook trust") && !run.out.contains("trust_level") && !run.out.contains("안 먹는다"));
    assert!(run.out.to_lowercase().contains("codex") && !run.out.contains('①') && !run.out.contains('②'));
    assert!(!run.out.contains(CLAUDE_TRUST) && !run.out.contains("아직 untrusted"));
    assert!(read(&codex, MANIFEST).lines().any(|line| line.starts_with(".codex/agents") && line.contains("@render")));
    for relpath in ["AGENTS.md", ".codex/agents/developer.toml"] {
        assert!(operational_tokens(&read(&codex, relpath)).is_empty(), "{relpath}");
    }
    assert_eq!(receipt_harnesses(&codex), ["codex"]);

    let opencode = lab.at("opencode");
    let run = lab.import(&["--new", &shown(&opencode), "--harness", "opencode", "--name", "Oc"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    bootstrap_contract(&opencode);
    assert!(!run.out.contains(CLAUDE_TRUST) && !run.out.contains(CODEX_TRUST));
    assert!(run.out.contains("{{OPENCODE_PRO_MODEL}} TODO 표시"), "{}", run.out);
    assert_eq!(conf_value(&opencode, "harness.opencode.pro_model"), None);
    let mut cards: Vec<String> = std::fs::read_dir(rel(&opencode, ".opencode/agents")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|name| name.ends_with(".md")).collect();
    cards.sort();
    assert_eq!(cards, ["architect.md", "code-reviewer.md", "developer-hard.md", "developer.md", "pm.md", "researcher.md"]);
    assert!(rel(&opencode, ".claude/skills").is_dir() && !rel(&opencode, ".claude/agents").exists());
    assert!(operational_tokens(&read(&opencode, "AGENTS.md")).is_empty());
    // 하네스 부름은 그 설치의 하네스 설정 반영 조회(codex 앱 서버, opencode 모델 목록)와 opencode 모델 해소의 목록뿐이다.
    let calls = lab.harness_calls();
    assert!(calls.iter().all(|call| call.starts_with("opencode ") || call == "codex app-server --stdio"), "{calls:?}");
    assert_eq!(calls.iter().filter(|call| *call == "codex app-server --stdio").count(), 1, "{calls:?}");
}

/// Python `test_fresh_adopter_runtime_smoke.py::test_fresh_codex_adopter_scaffold_lints_clean_and_bootstrap_card` — codex 로 설치한 새 홈은
/// 위임 역할 TOML 넷에 자리 표시가 남지 않고 PM 카드(pm.toml)가 없으며(PM 은 메인 세션), 막는 lint 가 깨끗하다. 트리·신뢰 안내는
/// `new_codex_and_opencode_homes`, 부트스트랩 카드의 codex 절은 `pm-core` `bootstrap_card` 시험이 본다.
#[test]
fn fresh_codex_home_lints_clean() {
    let lab = Lab::new("imp-codex-lint");
    let home = lab.installed("codex", "codex", &[]);
    for name in ["architect", "code-reviewer", "developer", "researcher"] {
        let text = read(&home, &format!(".codex/agents/{name}.toml"));
        assert!(!text.contains("{{"), "{name}: {text}");
    }
    assert!(!rel(&home, ".codex/agents/pm.toml").exists());
    for relpath in [".codex/config.toml", ".codex/hooks.json"] {
        assert!(rel(&home, relpath).is_file(), "{relpath}");
    }
    assert!(!rel(&home, ".gitignore").exists(), "뿌리 `.gitignore` 는 프로젝트가 정한다");
    let lint = lab.pm(&home, &["board", "lint", "--blocking"]);
    assert_eq!(lint.code, 0, "{}\n{}", lint.out, lint.err);
}

/// `all` 과 조합: 어댑터 셋, 공유 `AGENTS.md` 는 중립 원본과 두 표기, 공유 wiki 표기, 카드, 다시 열기 알림 한 번, manifest 는 고른 판의
/// 합집합, 그 뒤 갱신은 조용함. Python `test_fresh_adopter_all_installs_every_registered_harness_adapter`,
/// `test_fresh_adopter_all_folds_shared_agents_entry_to_neutral_source`, `test_harness_combination_is_order_independent_and_duplicate_safe`,
/// `test_multi_harness_shared_wiki_lists_only_installed_native_entries`(3), `test_new_install_draws_the_cards_of_the_installed_harnesses`,
/// `test_install_says_to_reopen_sessions_once`, `test_weight_full_excludes_lite_variants`, R6-06 넘김
/// `test_combination_install_manifest_is_selected_tree_union`·`test_arbitrary_selection_manifest_union_survives_pm_update`(2).
#[test]
fn all_and_combinations() {
    let lab = Lab::new("imp-all");
    let all = lab.at("all");
    let run = lab.import(&["--new", &shown(&all), "--harness", "all"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    for relpath in [".claude", ".opencode", ".codex", ".agents"] {
        assert!(rel(&all, relpath).is_dir(), "{relpath}");
    }
    assert!(all.join("CLAUDE.md").is_file() && all.join("AGENTS.md").is_file());
    assert_eq!(receipt_harnesses(&all), HARNESSES);
    let agents = read(&all, "AGENTS.md");
    assert!(agents.contains("`/pm-bootstrap`(opencode·agy) / `$pm-bootstrap`(codex)"), "{agents}");
    assert!(read(&all, RECEIPT).contains("\"template\": \"templates/codex/AGENTS.md\""), "공유 AGENTS.md 는 중립 하네스 원본");
    let role = read(&all, ".project_manager/wiki/pm_role.md");
    assert!(role.contains("(codex)") && role.contains("(claude·opencode·agy)"), "공유 wiki 병기 표기");
    assert!(rel(&all, ".claude/agents/architect.md").is_file() && rel(&all, ".codex/agents/architect.toml").is_file());
    assert_eq!(run.out.matches(SESSION_REOPEN_NOTICE).count(), 1);
    let manifest = read(&all, MANIFEST);
    for path in [".claude/agents", ".codex/agents", ".opencode/agents"] {
        assert!(manifest.lines().any(|line| line.starts_with(path)), "합집합에 {path} 가 없다");
    }
    assert!(run.out.contains("  engine.manifest: 선택된 4개 트리 선언의 합집합"));
    lab.commit(&all);
    let without_receipt = |tree: Vec<(String, Vec<u8>)>| tree.into_iter().filter(|(path, _)| !path.starts_with(".project_manager/.local")).collect::<Vec<_>>();
    let before = snapshot(&all);
    let update = lab.pm(&all, &["update", "--finish"]);
    assert_eq!(update.code, 0, "{}\n{}", update.out, update.err);
    assert_eq!(without_receipt(snapshot(&all)), without_receipt(before), "합집합 설치 뒤 갱신이 파일을 바꿨다");
    assert!(added_block_paths(&all).is_empty(), "추가 하네스 구획이 생겼다");
    assert_manifest_is_selected_union(&all, &["claude_code", "opencode", "codex", "agy"]);
    // 엔진 소유 파일을 내용만 망가뜨리면(줄 끝 표기는 그대로) 갱신 한 번이 설치 직후 바이트로 되돌린다.
    restores_after_one_update(&lab, &all, &[".claude/.gitignore", ".opencode/plugins/git-check.js", ".codex/agents/developer.toml"]);
    let claude_codex = lab.at("claude-codex");
    assert_eq!(lab.import(&["--new", &shown(&claude_codex), "--harness", "claude,codex", "--name", "Set Selection"]).code, 0);
    assert_manifest_is_selected_union(&claude_codex, &["claude_code", "codex"]);
    restores_after_one_update(&lab, &claude_codex, &[".claude/.gitignore", ".codex/agents/developer.toml"]);
    // 공유 wiki 의 진입 표기는 설치한 하네스만 든다.
    let codex_opencode = lab.at("codex-opencode");
    assert_eq!(lab.import(&["--new", &shown(&codex_opencode), "--harness", "codex,opencode", "--name", "Shared Entry"]).code, 0);
    for (home, labels) in [(&claude_codex, &["claude", "codex"][..]), (&codex_opencode, &["codex", "opencode"]), (&all, &["claude", "codex", "opencode", "agy"])] {
        let (prefixes, found) = entry_notation(&read(home, ".project_manager/wiki/pm_role.md"));
        assert_eq!(prefixes, ['$', '/'].into_iter().collect::<std::collections::BTreeSet<_>>(), "{}", shown(home));
        assert_eq!(found, labels.iter().map(|label| label.to_string()).collect::<std::collections::BTreeSet<_>>(), "{}", shown(home));
    }
    let agents = read(&codex_opencode, "AGENTS.md");
    assert!(agents.contains("(codex)") && agents.contains("(opencode)"), "{agents}");

    let pair = lab.at("pair");
    let run = lab.import(&["--new", &shown(&pair), "--harness", "opencode,claude,opencode"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.starts_with(&format!("[pm import] --new {}  harness=claude,opencode  weight=full\n", shown(&pair))), "{}", run.out);
    assert!(pair.join(".claude").is_dir() && pair.join("CLAUDE.md").is_file() && pair.join(".opencode").is_dir() && pair.join("AGENTS.md").is_file());
    assert!(read(&pair, "CLAUDE.md").contains(FULL_CLAUDE_MARKER) && read(&pair, "AGENTS.md").contains(FULL_AGENTS_MARKER));
    assert!(!pair.join("AGENTS.lite.md").exists() && !pair.join("CLAUDE.lite.md").exists());
    assert_manifest_is_selected_union(&pair, &["claude_code", "opencode"]);
    for relpath in [".opencode/agents/developer.md", ".opencode/lib/git-check-core.cjs", ".opencode/plugins/git-check.js", ".opencode/pm-instructions.md"] {
        assert!(rel(&pair, relpath).is_file(), "{relpath}");
    }
}

/// board submodule 의 ignore 는 `.gitmodules` 와 홈 git 설정 둘 다 all 이다.
fn board_ignore_is_all(lab: &Lab, home: &Path) {
    let key = "submodule..project_manager/board.ignore";
    assert_eq!(git(&lab.tmp, home, &["config", "-f", ".gitmodules", "--get", key]).trim(), "all");
    assert_eq!(git(&lab.tmp, home, &["config", "--get", key]).trim(), "all");
}

/// 홈 manifest 의 경로 집합은 고른 하네스별 판 manifest 경로의 합집합과 같다(Python `test_combination_install_manifest_is_selected_tree_union`).
fn assert_manifest_is_selected_union(home: &Path, dirs: &[&str]) {
    let installed: std::collections::BTreeSet<String> =
        pm_core::manifest_rules::parse_manifest_text(&read(home, MANIFEST)).into_iter().map(|entry| entry.path).collect();
    let mut expected = std::collections::BTreeSet::new();
    for dir in dirs {
        let paths: std::collections::BTreeSet<String> = pm_infra::shipped::template_manifest(dir).unwrap().into_iter().map(|entry| entry.path).collect();
        assert!(paths.is_subset(&installed), "{dir}: 판 선언이 합집합에서 빠졌다");
        expected.extend(paths);
    }
    assert_eq!(installed, expected, "{}", shown(home));
}

/// 커밋한 홈의 엔진 소유 파일을 내용만 바꾼 뒤(줄 끝 표기는 원본대로) 갱신 한 번이 설치 직후 바이트로 되돌린다
/// (Python `test_arbitrary_selection_manifest_union_survives_pm_update`).
fn restores_after_one_update(lab: &Lab, home: &Path, victims: &[&str]) {
    lab.commit(home);
    let mut expected = Vec::new();
    for relpath in victims {
        let original = std::fs::read(rel(home, relpath)).unwrap();
        let stale = matching_newlines(&format!("stale {relpath}\n"), &original);
        assert_ne!(stale.as_bytes(), original.as_slice());
        std::fs::write(rel(home, relpath), stale).unwrap();
        expected.push((relpath, original));
    }
    let update = lab.pm(home, &["update", "--finish"]);
    assert_eq!(update.code, 0, "{}\n{}", update.out, update.err);
    for (relpath, original) in expected {
        assert_eq!(std::fs::read(rel(home, relpath)).unwrap(), original, "{relpath} 가 갱신 한 번으로 되돌아오지 않았다");
    }
}

/// 공유 wiki 의 진입 표기(`` `/pm-…`(라벨) ``·`` `$pm-…`(라벨) ``)의 앞붙임과 라벨 집합.
fn entry_notation(text: &str) -> (std::collections::BTreeSet<char>, std::collections::BTreeSet<String>) {
    let mut prefixes = std::collections::BTreeSet::new();
    let mut labels = std::collections::BTreeSet::new();
    for (index, _) in text.match_indices("pm-") {
        let Some(prefix) = text[..index].chars().last().filter(|c| *c == '/' || *c == '$') else { continue };
        if !text[..index - prefix.len_utf8()].ends_with('`') {
            continue;
        }
        let rest = &text[index..];
        let Some(close) = rest.find('`') else { continue };
        let Some(tail) = rest[close + 1..].strip_prefix('(') else { continue };
        let Some(end) = tail.find(')') else { continue };
        let grouped = &tail[..end];
        let names: Vec<&str> = grouped.split('·').collect();
        if names.iter().all(|name| HARNESSES.contains(name)) && !rest[..close].contains(char::is_whitespace) {
            prefixes.insert(prefix);
            labels.extend(names.iter().map(|name| name.to_string()));
        }
    }
    (prefixes, labels)
}

/// `--weight lite`: 진입 문서가 lite 변종(이름은 바뀌어 놓인다), 치환, 계획 줄, 설치 기록의 실제 원본.
/// Python `test_weight_lite_claude_places_lite_entry`, `test_weight_lite_opencode_places_lite_entry`,
/// `test_weight_lite_combination_places_both_lite_entries`, `test_weight_lite_substitutes_operational_placeholders`,
/// `test_weight_lite_dry_run_shows_rename`, `test_lite_import_receipt_records_actual_renamed_entry_source`.
#[test]
fn lite_weight_places_lite_entries() {
    let lab = Lab::new("imp-lite");
    let home = lab.at("lite");
    let dry = lab.import(&["--new", &shown(&home), "--harness", "claude", "--weight", "lite", "--dry-run"]);
    assert_eq!(dry.code, 0);
    assert!(dry.out.contains("CLAUDE.lite.md") && dry.out.contains("CLAUDE.md") && !home.exists(), "{}", dry.out);
    let run = lab.import(&["--new", &shown(&home), "--harness", "claude,opencode", "--weight", "lite", "--name", "Lite Sub"]);
    assert_eq!(run.code, 0, "{}", run.err);
    for doc in ["CLAUDE.md", "AGENTS.md"] {
        let text = read(&home, doc);
        assert!(text.contains(LITE_MARKER) && !text.contains(FULL_CLAUDE_MARKER) && !text.contains(FULL_AGENTS_MARKER), "{doc}");
        assert!(operational_tokens(&text).is_empty() && (doc != "CLAUDE.md" || text.contains("Lite Sub")), "{doc}");
    }
    assert!(!home.join("CLAUDE.lite.md").exists() && !home.join("AGENTS.lite.md").exists());
    assert!(!run.err.contains("CLAUDE.md") && !run.err.contains("AGENTS.md"), "진입 문서 충돌 경고: {}", run.err);
    assert!(read(&home, RECEIPT).contains("\"template\": \"templates/claude_code/CLAUDE.lite.md\""), "{}", read(&home, RECEIPT));
}

/// `--harness` 생략은 PATH 에 있는 하네스, 없으면 쓰기 전 거절, 고른 하네스가 PATH 에 없으면 거절(R7-05 가 남긴 설치 앞 PATH 검사 포함).
/// Python `test_t1082_default_installs_only_harnesses_on_path`, `test_t1082_default_with_every_harness_on_path_is_all`,
/// `test_t1082_default_without_any_harness_on_path_stops_before_any_file`, `test_t1082_explicit_harness_missing_on_path_stops_with_one_line`(2),
/// `test_harness_ctx_limits.py::test_t0955_opencode_install_without_opencode_refuses`, `test_t1084_into_reinstall_skips_harnesses_missing_on_path`
/// (사용 한도 줄은 R7-05).
#[test]
fn harness_default_follows_path() {
    let lab = Lab::new("imp-path");
    let only = lab.at("only");
    let run = lab.pm_with(lab.root(), lab.root(), &["import", "--new", &shown(&only)], &lab.path_with(&["claude"]), &[]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(run.out.lines().next().unwrap(), "[pm import] 하네스(--harness 생략): PATH 에 있는 claude 를 설치합니다. PATH 에 없어 뺀 하네스: opencode, codex, agy.");
    assert_eq!(receipt_harnesses(&only), ["claude"]);
    assert!(!only.join(".codex").exists() && !only.join(".opencode").exists());
    let every = lab.at("every");
    let run = lab.import(&["--new", &shown(&every)]);
    assert_eq!(run.out.lines().next().unwrap(), "[pm import] 하네스(--harness 생략): PATH 에 있는 claude, opencode, codex, agy 를 설치합니다.");
    assert_eq!(receipt_harnesses(&every), HARNESSES);

    let none = lab.at("none");
    let run = lab.pm_with(lab.root(), lab.root(), &["import", "--new", &shown(&none)], &lab.git_path(), &[]);
    assert_eq!((run.code, run.out.as_str()), (1, ""));
    assert_eq!(run.err, "오류: 이 PC 의 PATH 에 하네스 실행 파일(claude, opencode, codex, agy)이 하나도 없습니다. 쓸 하네스를 설치하거나 그 실행 파일 폴더를 PATH 에 넣은 뒤 다시 실행하십시오.\n");
    assert!(!none.exists());
    for (harness, missing) in [("claude,codex", "codex"), ("opencode", "opencode")] {
        let run = lab.pm_with(lab.root(), lab.root(), &["import", "--new", &shown(&none), "--harness", harness], &lab.path_with(&["claude"]), &[]);
        assert_eq!((run.code, run.out.as_str()), (1, ""), "{harness}");
        assert!(run.err.starts_with(&format!("오류: --harness 로 고른 {missing} 의 실행 파일이 PATH 에 없습니다. 설치하거나 PATH 에 넣은 뒤 다시 실행")), "{}", run.err);
        assert!(!none.exists() && run.err.lines().count() == 1);
    }
    // 기록에 셋이 있는 홈을 PATH 에 claude 만 두고 `--into`: claude 만 다시 깔고 다른 하네스 파일은 그대로, 기록은 셋 그대로.
    lab.commit(&every);
    let kept: Vec<(&str, Vec<u8>)> = [".codex/agents/developer.toml", ".codex/config.toml", ".opencode/opencode.jsonc"].into_iter().map(|path| (path, std::fs::read(rel(&every, path)).unwrap())).collect();
    let run = lab.pm_with(lab.root(), lab.root(), &["import", "--into", &shown(&every)], &lab.path_with(&["claude"]), &[]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(run.out.lines().next().unwrap(), "[pm import] 하네스(--harness 생략): PATH 에 있는 claude 를 설치합니다. PATH 에 없어 뺀 하네스: opencode, codex, agy.");
    for (path, bytes) in kept {
        assert_eq!(std::fs::read(rel(&every, path)).unwrap(), bytes, "{path}");
    }
    assert_eq!(receipt_harnesses(&every), HARNESSES);
}

/// `--dry-run`: 대상을 만들지 않고, `--into` 는 바꾸지 않으며 계획(백업 자리·git 판단·`[backup+copy]`), opencode 모델 해소 계획, 채우기
/// 계획, board submodule 계획을 보이고 하네스를 띄우지 않는다. 설치 기록도 쓰지 않는다.
/// Python `test_dry_run_does_not_touch_fs`, `test_dry_run_into_does_not_modify`(git 저장소 대상), `test_dry_run_into_no_change_and_shows_git_decision`,
/// `test_dry_run_opencode_model_plan_flag`, `test_dry_run_opencode_model_plan_conf`, `test_dry_run_opencode_model_plan_non_tty_todo`,
/// `test_dry_run_claude_only_no_model_plan`, `test_dry_run_auto_does_not_touch_fs`, `test_dry_run_auto_does_not_call_real_harness`,
/// `test_dry_run_auto_prints_fill_plan`, `test_dry_run_auto_plan_check_not_passed_states_manual_fallback`,
/// `test_dry_run_auto_plan_check_passed_states_live`, `test_dry_run_no_board_side_effects`, `test_planning_paths_do_not_write_a_receipt`(import 몫).
#[test]
fn dry_run_plans_without_touching_anything() {
    let lab = Lab::new("imp-dry");
    let fresh = lab.at("fresh");
    let run = lab.import(&["--new", &shown(&fresh), "--harness", "claude", "--dry-run"]);
    assert_eq!(run.code, 0);
    assert!(!fresh.exists() && run.out.ends_with("[dry-run] 적용 안 함 (파일시스템 미변경).\n") && !run.out.contains("opencode 모델 해소 계획"));
    let into = lab.repo("into");
    write(&into, ".gitattributes", "keep\n");
    let before = snapshot(&into);
    let run = lab.import(&["--into", &shown(&into), "--harness", "claude", "--dry-run"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(snapshot(&into), before);
    assert!(run.out.contains("  백업 위치: .pm_import_backups/") && run.out.contains("· git work tree (추적&미변경 0 백업 생략)"), "{}", run.out);
    assert!(run.out.contains(&format!("[backup+copy] {}", shown(&rel(&into, ".gitattributes")))), "{}", run.out);

    let oc = lab.at("oc");
    let run = lab.import(&["--new", &shown(&oc), "--harness", "opencode", "--opencode-model", MODEL, "--dry-run"]);
    assert!(run.out.contains("  [dry-run] opencode 모델 해소 계획") && run.out.contains("    stdin tty: False"));
    assert!(run.out.contains(&format!("    경로: flag → --opencode-model '{MODEL}' 로 치환.")) && !oc.exists());
    let run = lab.import(&["--new", &shown(&oc), "--harness", "opencode", "--dry-run"]);
    assert!(run.out.contains("    경로: todo → 비-tty(또는 opencode 부재) — 치환 안 함·TODO 마커로 대체."), "{}", run.out);
    let installed = lab.installed("oc-conf", "opencode", &["--opencode-model", MODEL]);
    let run = lab.import(&["--into", &shown(&installed), "--harness", "opencode", "--dry-run"]);
    let plan: Vec<&str> = run.out.lines().filter(|line| line.starts_with("    경로:")).collect();
    assert_eq!(plan, [format!("    경로: conf → 이 홈 local.conf 값 '{MODEL}' 로 그림.")]);

    let calls_before = lab.harness_calls().len();
    let run = lab.import(&["--new", &shown(&fresh), "--harness", "claude", "--fill", "auto", "--dry-run"]);
    assert!(run.out.contains("  fill=auto  harness=claude  → stub/미구동(통과 조건 미충족 — 안전)"), "{}", run.out);
    assert!(run.out.contains("    채울 대상 토큰: ") && run.out.contains("{{PROJECT_CONSTRAINTS}}") && run.out.contains("    fill harness: claude"));
    assert!(run.out.contains("    통과 조건: 미충족(PM_IMPORT_LIVE_HARNESS 미설정) → 적용 시 manual 로 대체(TODO 표시·하니스 미구동)."));
    let run = lab.import_env(&["--new", &shown(&fresh), "--harness", "claude", "--fill", "auto", "--dry-run"], &[("PM_IMPORT_LIVE_HARNESS", "1")]);
    assert!(run.out.contains("    통과 조건: 충족 → 적용 시 실 하니스 구동(제안 — 사람 검토 전제)."), "{}", run.out);
    assert_eq!(lab.harness_calls().len(), calls_before, "dry-run 이 하네스를 띄웠다");
    assert!(!fresh.exists());

    let bare = lab.at("board.git");
    git(&lab.tmp, lab.root(), &["init", "-q", "--bare", &shown(&bare)]);
    let run = lab.import(&["--new", &shown(&fresh), "--harness", "claude", "--board-submodule", "--board-remote", &shown(&bare), "--dry-run"]);
    assert!(run.out.contains(&format!("  board submodule: {} → .project_manager/board (빈 remote 면 구조 init+push·ignore=all)", shown(&bare))));
    assert!(!fresh.exists());
    assert_ne!(common::git_run(&lab.tmp, &bare, &["rev-parse", "--verify", "HEAD"]).code, 0, "dry-run 이 원격에 올렸다");

    // 설치 기록 없는 저장소의 계획 경로는 기록을 쓰지 않는다.
    let run = lab.import(&["--into", &shown(&into), "--harness", "codex", "--dry-run"]);
    assert_eq!(run.code, 0);
    assert!(!rel(&into, RECEIPT).exists());
}

/// 값·대상 거절은 쓰기 전이다(N1·N2·N3, Python 글). Python `test_new_rejects_non_empty_dir`·`test_new_rejects_non_empty_dir_in_dry_run`,
/// `test_new_rejects_existing_file_path`, `test_into_rejects_nonexistent_path`·`test_into_rejects_nonexistent_path_in_dry_run`, `test_into_rejects_file_path`,
/// `test_board_submodule_requires_remote`, `test_board_submodule_requires_new`, `test_board_remote_without_submodule_rejected`,
/// `test_board_remote_credential_in_url_rejected`, `test_board_remote_leading_dash_rejected`,
/// `test_into_non_git_subdir_leaves_parent_hook_untouched`(N2), 설계 8.1 의 1~4(N1, N2, 막는 옛 키, 줄 나눔·제어 문자).
#[test]
fn value_and_target_refusals_write_nothing() {
    let lab = Lab::new("imp-refuse");
    let occupied = lab.at("occupied");
    write(&occupied, "user.txt", "user data\n");
    for dry in [false, true] {
        let mut args = vec!["--new".to_string(), shown(&occupied), "--harness".into(), "claude".into()];
        if dry {
            args.push("--dry-run".into());
        }
        let argv: Vec<&str> = args.iter().map(String::as_str).collect();
        refused(&lab, &argv, &occupied, "오류: --new 대상이 비어있지 않습니다: ");
    }
    let file = lab.at("file.txt");
    std::fs::write(&file, "user file\n").unwrap();
    refused(&lab, &["--new", &shown(&file), "--harness", "claude"], &file, "--new 대상이 디렉토리가 아닌 기존 파일입니다");
    refused(&lab, &["--into", &shown(&file), "--harness", "claude"], &file, "--into 대상이 존재하는 디렉토리가 아닙니다");
    let missing = lab.at("missing");
    for extra in [None, Some("--dry-run")] {
        let mut argv = vec!["--into", "", "--harness", "claude"];
        let shown_missing = shown(&missing);
        argv[1] = &shown_missing;
        argv.extend(extra);
        refused(&lab, &argv, &missing, "--into 대상이 존재하는 디렉토리가 아닙니다");
    }
    let plain = lab.at("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let err = refused(&lab, &["--into", &shown(&plain), "--harness", "claude"], &plain, "오류: --into 대상이 git 저장소가 아닙니다: ");
    assert_eq!(err, format!("오류: --into 대상이 git 저장소가 아닙니다: {}. PM 홈은 자기 git 저장소의 최상위여야 합니다(원격 연결은 없어도 됩니다). 대상에서 git init 을 먼저 하거나, 새 홈은 --new 로 만드세요.\n", shown(&plain)));
    let parent = lab.repo("parent");
    write(&parent, ".git/hooks/pre-push", "#!/bin/sh\nexit 0\n");
    let sub = rel(&parent, "sub");
    std::fs::create_dir_all(&sub).unwrap();
    let hook = std::fs::read(rel(&parent, ".git/hooks/pre-push")).unwrap();
    let err = refused(&lab, &["--into", &shown(&sub), "--harness", "claude"], &sub, "오류: --into 대상이 자기 git 저장소의 최상위가 아닙니다: ");
    // 최상위는 제품과 같은 함수로 만든 표시(풀린 경로, Windows 는 `\` 구분자, `\\?\` 앞붙임 없음)다.
    let top = pm_infra::paths::display(&pm_infra::paths::resolve_lenient(&parent).unwrap());
    assert!(err.contains(&format!("(이 폴더를 담은 저장소의 최상위: {top})")), "{err}");
    assert_eq!(std::fs::read(rel(&parent, ".git/hooks/pre-push")).unwrap(), hook);
    assert!(!sub.join(".git").exists());

    let target = lab.at("never");
    let t = shown(&target);
    refused(&lab, &["--new", &t, "--harness", "claude", "--board-submodule"], &target, "--board-remote");
    let repo = lab.repo("board-into");
    refused(&lab, &["--into", &shown(&repo), "--harness", "claude", "--board-submodule", "--board-remote", "x"], &repo, "--board-submodule 은 --new 와 함께만");
    refused(&lab, &["--new", &t, "--harness", "claude", "--board-remote", "x"], &target, "--board-remote 는 --board-submodule 과 함께");
    refused(&lab, &["--new", &t, "--harness", "claude", "--board-submodule", "--board-remote", "https://u:p@e.invalid/b.git"], &target, "거부");
    refused(&lab, &["--new", &t, "--harness", "claude", "--board-submodule", "--board-remote=-x"], &target, "오류: --board-remote 값 거부 — ");
    for (option, value) in [("--name", "a\nb"), ("--name", "a\u{2028}b"), ("--opencode-model", "ollama/a\nb")] {
        let assignment = format!("{option}={value}");
        let err = refused(&lab, &["--new", &t, "--harness", "opencode", &assignment], &target, &format!("오류: {option} 값에 줄을 나누는 글자가 있습니다: "));
        assert_eq!(err.lines().count(), 1, "{err:?}");
    }
    let err = refused(&lab, &["--new", &t, "--harness", "claude", "--name=a\u{7}b"], &target, "오류: --name 값에 제어 문자가 있습니다: 'a\\x07b'.");
    assert!(!err.contains('\u{7}'));
    let bad_dir = lab.at("bad\nname");
    refused(&lab, &["--new", &shown(&bad_dir), "--harness", "claude"], &bad_dir, "오류: --new 대상 경로에 줄을 나누는 글자나 제어 문자가 있습니다: ");
}

/// clap 인자 오류는 2: 모르는·빈 하네스, `--from`(U1-A), 값 밖, 대상 둘. Python `test_unknown_or_empty_harness_selection_fails_loud`,
/// `test_fill_harness_help_lists_and_import_default_are_registry_derived`(값 목록 부분).
#[test]
fn argument_errors_exit_two() {
    let lab = Lab::new("imp-args");
    let target = lab.at("t");
    let t = shown(&target);
    for args in [
        vec!["--new", &t, "--harness", "claude,unknown"],
        vec!["--new", &t, "--harness", "claude,,codex"],
        vec!["--new", &t, "--from", "x"],
        vec!["--new", &t, "--into", &t],
        vec!["--new", &t, "--fill-harness", "bogus"],
        vec!["--new", &t, "--weight", "heavy"],
        vec!["--harness", "claude"],
    ] {
        let run = lab.import(&args);
        assert_eq!(run.code, 2, "{args:?}: {}", run.err);
        assert!(!target.exists());
    }
    assert!(lab.import(&["--new", &t, "--harness", "claude,unknown"]).err.contains("미지원 harness: unknown"));
    let help = lab.import(&["--help"]);
    assert_eq!(help.code, 0);
    assert!(help.out.contains("--fill-harness") && help.out.contains("claude, opencode, codex"), "{}", help.out);
}

/// `--upstream` 은 없는 인자다(사용자 결정 2026-12-16: 받는 곳은 import 가 판 고정의 기본 릴리즈 주소로 정하고, 바꾸려면
/// `pm config upstream set`). 다른 모르는 인자와 같은 종료 코드·글이고 대상을 만들지 않는다.
#[test]
fn the_upstream_argument_is_an_unknown_argument() {
    let lab = Lab::new("imp-noup");
    let target = lab.at("t");
    let t = shown(&target);
    let upstream = lab.import(&["--new", &t, "--harness", "claude", "--upstream=x"]);
    let other = lab.import(&["--new", &t, "--harness", "claude", "--nonexistent=x"]);
    assert_eq!(upstream.code, 2, "{}", upstream.err);
    assert_eq!((upstream.code, upstream.out.as_str(), upstream.err.replace("--upstream", "--nonexistent")),
               (other.code, other.out.as_str(), other.err.clone()));
    assert!(!target.exists());
}

/// `--into` 의 자리 충돌·링크는 쓰기 전 거절이고 홈 밖 파일을 바꾸지 않는다(R6-02 계획 거절, 설계 8.1 의 8·9). 대상·임시·백업·조상 링크.
/// Python `test_into_rejects_file_vs_dir_conflict`·`test_into_file_vs_dir_conflict_in_dry_run`, `test_into_rejects_symlink_ancestor`·
/// `test_into_rejects_symlink_ancestor_in_dry_run`, `test_into_rejects_file_ancestor`·`test_into_file_ancestor_in_dry_run`,
/// `test_into_symlink_conflict_does_not_follow_link`(거절로 바꿈).
#[test]
fn into_place_conflicts_are_refused_before_writing() {
    let lab = Lab::new("imp-conflict");
    let home = lab.repo("home");
    let h = shown(&home);
    std::fs::create_dir_all(rel(&home, ".project_manager/wiki/pm_role.md")).unwrap();
    write(&home, ".project_manager/wiki/pm_role.md/inner.txt", "user dir content\n");
    for extra in [None, Some("--dry-run")] {
        let mut argv = vec!["--into", h.as_str(), "--harness", "claude"];
        argv.extend(extra);
        refused(&lab, &argv, &home, "dst 위치에 기존 디렉토리가 있어 파일을 쓸 수 없습니다");
    }
    std::fs::remove_dir_all(rel(&home, ".project_manager")).unwrap();
    std::fs::create_dir_all(rel(&home, "CLAUDE.md")).unwrap();
    refused(&lab, &["--into", &h, "--harness", "claude"], &home, "dst 위치에 기존 디렉토리가 있어 파일을 쓸 수 없습니다");
    std::fs::remove_dir_all(rel(&home, "CLAUDE.md")).unwrap();
    write(&home, ".claude", "나는 파일이다\n");
    for extra in [None, Some("--dry-run")] {
        let mut argv = vec!["--into", h.as_str(), "--harness", "claude"];
        argv.extend(extra);
        refused(&lab, &argv, &home, "오류: ");
    }
    std::fs::remove_file(rel(&home, ".claude")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let outside = lab.at("outside");
        write(&outside, "sentinel.txt", "외부 — 불변\n");
        let target_file = rel(&outside, "attrs");
        std::fs::write(&target_file, "external\n").unwrap();
        let outside_before = snapshot(&outside);
        // 조상 링크(.claude → 홈 밖 폴더).
        symlink(&outside, rel(&home, ".claude")).unwrap();
        for extra in [None, Some("--dry-run")] {
            let mut argv = vec!["--into", h.as_str(), "--harness", "claude"];
            argv.extend(extra);
            refused(&lab, &argv, &home, "오류: ");
        }
        std::fs::remove_file(rel(&home, ".claude")).unwrap();
        // 출하 파일 자리 링크(.gitattributes → 홈 밖 파일).
        symlink(&target_file, rel(&home, ".gitattributes")).unwrap();
        refused(&lab, &["--into", &h, "--harness", "claude"], &home, "dst 위치가 symlink 입니다");
        std::fs::remove_file(rel(&home, ".gitattributes")).unwrap();
        // 백업 자리 링크(.pm_import_backups → 홈 밖) — 백업이 필요한 기존 파일이 있을 때.
        write(&home, ".gitattributes", "keep\n");
        symlink(&outside, rel(&home, ".pm_import_backups")).unwrap();
        refused(&lab, &["--into", &h, "--harness", "claude"], &home, "오류: ");
        std::fs::remove_file(rel(&home, ".pm_import_backups")).unwrap();
        // board init 의 고정 임시 자리(local.conf.tmp → 홈 밖 파일).
        std::fs::create_dir_all(rel(&home, ".project_manager")).unwrap();
        symlink(&target_file, rel(&home, ".project_manager/local.conf.tmp")).unwrap();
        refused(&lab, &["--into", &h, "--harness", "claude"], &home, "오류: ");
        std::fs::remove_file(rel(&home, ".project_manager/local.conf.tmp")).unwrap();
        assert_eq!(snapshot(&outside), outside_before, "홈 밖 파일이 바뀌었다");
        assert_eq!(std::fs::read_to_string(&target_file).unwrap(), "external\n");
        // 대상 자체가 링크면 링크를 풀어 그 저장소에 설치한다(링크는 그대로).
        let link = lab.at("home-link");
        symlink(&home, &link).unwrap();
        let run = lab.import(&["--into", &shown(&link), "--harness", "claude"]);
        assert_eq!(run.code, 0, "{}", run.err);
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink() && home.join("CLAUDE.md").is_file());
        assert!(run.out.contains(&format!("✓ import 완료: {h}")), "{}", run.out);
    }
}

/// Python `test_pm_import.py::test_t0956_guided_first_work_folder_then_claim` — `--new` 설치는 자기 행에 git(홈 절대 경로)·base(지금
/// 브랜치)를 적고, 첫 커밋 뒤 안내한 첫 작업 폴더 명령(`config worktree add <repo> --user-ack <repo>`)이 0 이다. task 를 만들어 그 폴더를
/// 빌린 뒤 초안을 만들고 본문을 채운다. 브랜치 없는 폴더라 `cluster new` 는 1 로 멈추며 실행할 `task branch` 명령을 싣고, 그 명령 뒤
/// cluster new·promote·claim 이 0 이다.
#[test]
fn guided_first_work_folder_then_claim() {
    let lab = Lab::new("imp-guided");
    let home = lab.installed("adopter", "claude", &[]);
    let name = home.file_name().unwrap().to_string_lossy().into_owned();
    let branch = common::git(&lab.tmp, &home, &["symbolic-ref", "--short", "HEAD"]).trim().to_string();
    common::git(&lab.tmp, &home, &["config", "user.email", "t0956@example.invalid"]);
    common::git(&lab.tmp, &home, &["config", "user.name", "t0956"]);
    let areas = read(&home, ".project_manager/areas.md");
    let own: Vec<&str> = areas.lines().filter(|line| line.starts_with(&format!("| {name} |"))).collect();
    assert_eq!(own.len(), 1, "{areas}");
    let cells: Vec<&str> = own[0].trim_matches('|').split('|').map(str::trim).collect();
    let header: Vec<&str> = areas.lines().find(|line| line.starts_with("| repo |")).unwrap().trim_matches('|').split('|').map(str::trim).collect();
    let cell = |key: &str| cells[header.iter().position(|column| *column == key).unwrap()];
    assert_eq!((cell("git"), cell("base")), (shown(&home).as_str(), branch.as_str()));
    let ok = |args: &[&str]| {
        let run = lab.pm(&home, args);
        assert_eq!(run.code, 0, "{args:?}\n{}\n{}", run.out, run.err);
    };
    ok(&["config", "worktree", "add", &name, "--user-ack", &name]);
    assert!(home.join("work").join(format!("{name}_1")).is_dir());
    ok(&["config", "task", "new", "demo"]);
    ok(&["config", "alloc", &name, "--task", "demo"]);
    ok(&["board", "new", "first ticket", "--task", "demo"]);
    let drafts = std::fs::read_dir(rel(&home, ".project_manager/wiki/tickets/draft")).unwrap();
    let draft = drafts.flatten().map(|entry| entry.path()).find(|path| path.file_name().unwrap().to_string_lossy().starts_with("T-0001-")).unwrap();
    fill_ticket_file(&draft, &[]);
    let cluster = ["board", "cluster", "new", "first", "--tickets", "T-0001", "--task", "demo"];
    let stopped = lab.pm(&home, &cluster);
    assert_eq!(stopped.code, 1, "{}\n{}", stopped.out, stopped.err);
    let fix = format!("task branch demo work/{name}_1 demo --from {branch}");
    assert!(stopped.err.contains(&fix), "{}", stopped.err);
    ok(&["config", "task", "branch", "demo", &format!("work/{name}_1"), "demo", "--from", &branch]);
    ok(&cluster);
    ok(&["board", "promote", "T-0001"]);
    ok(&["board", "claim", "T-0001", "--task", "demo"]);
    let claimed = std::fs::read_dir(rel(&home, ".project_manager/wiki/tickets/claimed")).unwrap();
    assert!(claimed.flatten().any(|entry| entry.file_name().to_string_lossy().starts_with("T-0001-")));
}

/// `--new` 는 커밋할 이름이 없으면 폴더를 만들기 전에 멈춘다. `--into` 는 원격이 있는 저장소에도 커밋하지 않고 아무것도 올리지 않는다.
#[test]
fn first_commit_needs_an_identity_and_into_never_commits() {
    let lab = Lab::new("imp-commit");
    let home = lab.at("fresh");
    let run = lab.import_env(&["--new", &shown(&home), "--harness", "claude"], &[("GIT_COMMITTER_NAME", ""), ("GIT_AUTHOR_NAME", "")]);
    assert_eq!(run.code, 1, "{}\n{}", run.out, run.err);
    assert!(run.err.starts_with("오류: git 에 커밋할 이름과 메일이 없습니다."), "{}", run.err);
    assert!(!home.exists());

    let (repo, remote) = (lab.repo("existing"), lab.at("existing.git"));
    write(&repo, "a.txt", "a\n");
    lab.commit(&repo);
    git(&lab.tmp, lab.root(), &["init", "-q", "--bare", "--initial-branch=main", &shown(&remote)]);
    git(&lab.tmp, &repo, &["remote", "add", "origin", &shown(&remote)]);
    git(&lab.tmp, &repo, &["push", "-q", "-u", "origin", "main"]);
    let head = git(&lab.tmp, &repo, &["rev-parse", "HEAD"]);
    let run = lab.import(&["--into", &shown(&repo), "--harness", "claude"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(run.out.contains("기준 커밋 → ") && !run.out.contains("첫 커밋"), "{}", run.out);
    assert_eq!((git(&lab.tmp, &repo, &["rev-parse", "HEAD"]), git(&lab.tmp, &remote, &["rev-parse", "main"])), (head.clone(), head));
    assert!(lab.status(&repo).contains("?? CLAUDE.md"), "{}", lab.status(&repo));
}

/// Python `test_pm_import.py::test_into_keeps_the_repository_pre_push_hook` — PM 서명이 없는 pre-push 가 있는 기존 저장소에 `--into` 로
/// 깔아도 그 훅은 바이트 그대로이고, 덮지 않았다는 한 줄을 알린다.
#[test]
fn into_keeps_the_repository_pre_push_hook() {
    let lab = Lab::new("imp-into-hook");
    let repo = lab.repo("repo");
    let hooks = repo.join(".git").join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let foreign: &[u8] = b"#!/bin/sh\necho user-pre-push\n";
    std::fs::write(hooks.join("pre-push"), foreign).unwrap();
    let run = lab.import(&["--into", &shown(&repo), "--harness", "claude", "--name", "P"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert_eq!(std::fs::read(hooks.join("pre-push")).unwrap(), foreign);
    assert!(run.err.contains("이미 있는 pre-push 가 PM 훅이 아니라 그대로 둡니다"), "{}", run.err);
    assert!(!run.out.contains("✓ pre-push 훅 설치"), "{}", run.out);
}

/// 기존 기록의 거절은 쓰기 전: UTF-8 아닌 local.conf, 깨진 설치 기록(설계 8.1 의 3·11). 구표기 키 거절(N7)은 R9-03 이 지웠다(모르는 키). Python 판은 390 파일을 쓴 뒤에
/// 드러난다. 상위 schema 기록은 R6-03 이 schema 칸을 보지 않기로 해(K3) 거절하지 않는다.
#[test]
fn broken_existing_records_are_refused_before_writing() {
    let lab = Lab::new("imp-records");
    let home = lab.repo("home");
    let h = shown(&home);
    std::fs::create_dir_all(rel(&home, CONF).parent().unwrap()).unwrap();
    std::fs::write(rel(&home, CONF), b"project.name=\xff\n").unwrap();
    refused(&lab, &["--into", &h, "--harness", "claude"], &home, "");
    std::fs::remove_file(rel(&home, CONF)).unwrap();
    write(&home, RECEIPT, "{broken");
    refused(&lab, &["--into", &h, "--harness", "claude"], &home, "InstallReceiptError: 설치 기록 형식이 올바르지 않습니다");

    // 깔린 홈의 기록에 등록되지 않은 이름이 있으면 그 이름을 뺀 기록을 새로 쓰지 않는다.
    let installed = lab.installed("installed", "claude", &[]);
    let recorded = read(&installed, RECEIPT);
    let misspelled = recorded.replace("\"claude\"", "\"claude\", \"codx\"");
    assert_ne!(misspelled, recorded);
    write(&installed, RECEIPT, &misspelled);
    for args in [&["--into", &shown(&installed), "--harness", "agy"][..], &["--into", &shown(&installed), "--harness", "agy", "--dry-run"]] {
        let err = refused(&lab, args, &installed, "[중단] 설치 기록에 등록되지 않은 하네스 이름이 있어 프로젝트 파일을 바꾸지 않았다: codx. ");
        assert!(err.contains(" 를 고친 뒤 같은 명령을 다시 실행한다 (") && !err.contains("판정에서 제외합니다"), "{err}");
    }
    // 설치를 마친 홈(맞춘 판 기록이 있음)이 기록을 잃었으면 고른 하네스만 적은 기록을 새로 만들지 않는다. 줄이 알리는 대로 되살리면 된다.
    std::fs::remove_file(rel(&installed, RECEIPT)).unwrap();
    for args in [&["--into", &shown(&installed), "--harness", "agy"][..], &["--into", &shown(&installed), "--harness", "agy", "--dry-run"]] {
        let err = refused(&lab, args, &installed, "[중단] 홈에 .project_manager/install.json 이 없어 설치된 하네스를 알 수 없다: ");
        assert!(err.contains("(예: git checkout HEAD -- .project_manager/install.json)") && err.contains("1.x 에서 올리다 멈춘 홈이면 pm update 를 다시 실행한다"), "{err}");
    }
    common::git(&lab.tmp, &installed, &["checkout", "HEAD", "--", RECEIPT]);
    assert_eq!(read(&installed, RECEIPT), recorded);
    let again = lab.import(&["--into", &shown(&installed), "--harness", "agy"]);
    assert_eq!((again.code, receipt_harnesses(&installed)), (0, vec!["claude".to_string(), "agy".to_string()]), "{}", again.err);
}

/// `--into`: 빈 저장소·파일 있는 저장소에 설치, 기존 파일 중앙 백업, 프로젝트의 `.gitignore`·진입 문서는 그대로(그대로 두는 파일 안내), 다시 설치는 board 를 건드리지
/// 않고 사용자 local.conf 키·추가 리뷰어 값을 지킨다, 기록은 기존 ∪ 고른 것, 진입 문서 백업 줄은 실제로 쓴 자리.
/// Python `test_into_existing_dir_still_works`(빈 git 저장소), `test_into_backs_up_existing_files`, `test_idempotent_rerun_into`,
/// `test_into_local_conf_init_keys_take_precedence`, `test_into_reimport_round_trips_additional_reviewer_profile`(2),
/// `test_into_records_the_union_of_existing_and_selected`,
/// `test_claude_import_into_prints_conditional_trust_guidance`, `test_into_install_keeps_the_projects_gitignore_out_of_the_kept_notice`,
/// `test_into_install_keeps_the_projects_gitignore_and_hides_pc_settings`(PC 전용 설정 부분은 7단계),
/// `test_install_backup_plan_line_names_the_path_actually_written`, `test_receipt_keeps_preexisting_harness_even_if_files_are_gone`.
#[test]
fn into_installs_backs_up_and_keeps_user_values() {
    let lab = Lab::new("imp-into");
    let empty = lab.repo("empty");
    let run = lab.import(&["--into", &shown(&empty), "--harness", "claude", "--name", "OK"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(empty.join("CLAUDE.md").is_file() && rel(&empty, CONF).is_file());
    assert!(run.out.contains("이 디렉토리를 아직 trust 승인하지 않았다면") && !run.out.contains("이 프로젝트는 아직 untrusted"));
    assert!(run.out.contains("첫 대화형 `claude` 세션에서 trust 다이얼로그를 수락하면 적용"));

    let project = lab.repo("project");
    write(&project, ".gitignore", "node_modules/\n");
    write(&project, "CLAUDE.md", "# 우리 프로젝트\n");
    write(&project, ".claude/.gitignore", "scratch/\n");
    lab.commit(&project);
    write(&project, ".gitattributes", "sentinel\n");
    let today = common::today_utc();
    write(&project, &format!(".pm_import_backups/{today}/.claude/.gitignore"), "earlier backup\n");
    write(&project, ".claude/.gitignore", "scratch/\n");
    let run = lab.import(&["--into", &shown(&project), "--harness", "claude"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert_eq!(read(&project, ".gitignore"), "node_modules/\n");
    assert_eq!(read(&project, "CLAUDE.md"), "# 우리 프로젝트\n");
    let lines: Vec<&str> = run.out.lines().collect();
    // 뿌리 `.gitignore` 는 출하하지 않으므로 프로젝트 것이 그대로이고 계획에도 나오지 않는다.
    assert!(lines.contains(&"  [keep] CLAUDE.md") && !run.out.contains("] .gitignore"), "{}", run.out);
    let notice: Vec<&&str> = lines.iter().filter(|line| line.starts_with("⚠️  그대로 두는 파일 ")).collect();
    assert!(notice.len() == 1 && notice[0].starts_with("⚠️  그대로 두는 파일 1개(CLAUDE.md)는 "), "{notice:?}");
    assert_eq!(read(&project, &format!(".pm_import_backups/{today}/.gitattributes")), "sentinel\n");
    assert_ne!(read(&project, ".gitattributes"), "sentinel\n");
    assert!(std::fs::read_dir(&project).unwrap().flatten().all(|entry| !entry.file_name().to_string_lossy().contains(".backup.")));
    // `.claude/.gitignore` 는 git 추적·미변경이라 백업 없이 덮였고, 앞 백업은 그대로다.
    assert_eq!(read(&project, &format!(".pm_import_backups/{today}/.claude/.gitignore")), "earlier backup\n");
    lab.commit(&project);
    assert_eq!(lab.status(&project), "");

    // 설치된 홈 다시: board 그대로, 사용자 키·추가 리뷰어 값 유지, 기록은 기존 ∪ 고른 것.
    let home = lab.installed("home", "codex", &["--name", "Re"]);
    let conf = read(&home, CONF);
    write(&home, CONF, &format!("{conf}session=mine\nadditional_reviewer.harness=codex\nadditional_reviewer.model=gpt-5.2\nadditional_reviewer.reasoning=high\n"));
    lab.commit(&home);
    let board_before = snapshot(&rel(&home, ".project_manager/wiki/tickets"));
    let run = lab.import(&["--into", &shown(&home), "--harness", "claude", "--name", "Re"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(snapshot(&rel(&home, ".project_manager/wiki/tickets")), board_before);
    for (key, value) in [("session", "mine"), ("additional_reviewer.harness", "codex"), ("additional_reviewer.model", "gpt-5.2"), ("additional_reviewer.reasoning", "high")] {
        assert_eq!(conf_value(&home, key).as_deref(), Some(value), "{key}");
    }
    assert_eq!(conf_value(&home, "reviewer_cmd"), None);
    assert_eq!(receipt_harnesses(&home), ["claude", "codex"]);
    // 기록에 있던 하네스의 파일이 사라져도 다음 `--into` 가 기록에서 빼지 않는다.
    std::fs::remove_dir_all(rel(&home, ".codex")).unwrap();
    let run = lab.import(&["--into", &shown(&home), "--harness", "claude"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(receipt_harnesses(&home), ["claude", "codex"]);
}

/// 두 하네스 홈의 `--into`: 기존 독자 표기를 지키는 다시 그리기(백업 뒤), PM 이 깔지 않은 하네스 폴더는 독자로 보지 않음, 기록에서 뺀 하네스는
/// manifest 절도 빠짐, 이름·모델을 주지 않으면 홈 값 유지, 다른 하네스 절은 남김.
/// Python `test_into_existing_instance_renders_for_both_reader_harnesses`, `test_into_claude_on_adopter_owned_codex_tree_ships_claude_only_notation`,
/// `test_into_drops_a_harness_removed_from_the_install_record`, `test_into_without_name_or_model_keeps_the_homes_values`, R6-06 넘김
/// `test_into_keeps_the_homes_other_harnesses_for_the_next_update`.
#[test]
fn into_keeps_readers_and_home_values() {
    let lab = Lab::new("imp-readers");
    let codex = lab.installed("codex", "codex", &[]);
    assert!(read(&codex, ".project_manager/wiki/pm_state.md").contains("`$pm-handoff`"));
    let run = lab.import(&["--into", &shown(&codex), "--harness", "claude"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.contains("  [rerender] .project_manager/wiki/pm_state.md"), "{}", run.out);
    let role = read(&codex, ".project_manager/wiki/pm_role.md");
    assert!(role.contains("`$pm-bootstrap") && role.contains("`/pm-bootstrap"));
    assert!(read(&codex, ".project_manager/wiki/pm_state.md").contains("`/pm-handoff`(claude) / `$pm-handoff`(codex)"));
    let today = common::today_utc();
    assert!(rel(&codex, &format!(".pm_import_backups/{today}/.project_manager/wiki/pm_state.md")).is_file());

    let adopter = lab.repo("adopter");
    write(&adopter, ".codex/agents/mine.toml", "name = \"mine\"\n");
    let run = lab.import(&["--into", &shown(&adopter), "--harness", "claude"]);
    assert_eq!(run.code, 0, "{}", run.err);
    let role = read(&adopter, ".project_manager/wiki/pm_role.md");
    assert!(role.contains("`/pm-bootstrap") && !role.contains("$pm-bootstrap") && !role.contains("(claude)"));

    let all = lab.installed("all", "all", &["--name", "Keep Values", "--opencode-model", MODEL]);
    let conf = read(&all, CONF);
    write(&all, CONF, &format!("{conf}delegate.architect.harness=claude\ndelegate.architect.model=opus\n"));
    let manifest = read(&all, MANIFEST);
    for (case, harness_args) in [("생략", vec![]), ("claude", vec!["--harness", "claude"])] {
        let mut argv = vec!["--into", ""];
        let shown_all = shown(&all);
        argv[1] = &shown_all;
        argv.extend(harness_args.iter());
        let path = if case == "생략" { lab.path_with(&["claude"]) } else { lab.fake_path() };
        let mut full = vec!["import"];
        full.extend(argv.iter());
        let run = lab.pm_with(lab.root(), lab.root(), &full, &path, &[]);
        assert_eq!(run.code, 0, "{case}: {}", run.err);
        assert!(run.out.contains("  engine.manifest: 이 홈에 깔린 opencode, codex, agy 의 판 절을 남깁니다(이번에 다시 깔지 않음 · 다음 pm update 가 어댑터를 갱신)."), "{case}: {}", run.out);
        assert_eq!(read(&all, MANIFEST), manifest, "{case}");
    }
    let run = lab.import(&["--into", &shown(&all), "--harness", "all"]);
    assert!(run.out.contains(&format!("✓ {{{{OPENCODE_PRO_MODEL}}}} 이 홈 local.conf 값 '{MODEL}' 로 그림")), "{}", run.out);
    // Windows 는 지난 교체가 옆으로 옮겨 둔 옛 실행 파일(`pm.old-*.exe`)을 다음 실행이 치우므로 전후 비교에서 뺀다.
    let aside = |path: &str| cfg!(windows) && path.rsplit('/').next().is_some_and(|name| name.starts_with("pm.old-"));
    let without_backups =
        |tree: Vec<(String, Vec<u8>)>| tree.into_iter().filter(|(path, _)| !path.starts_with(".pm_import_backups") && !aside(path)).collect::<Vec<_>>();
    let first = without_backups(snapshot(&all));
    assert_eq!(lab.import(&["--into", &shown(&all), "--harness", "all"]).code, 0);
    assert_eq!(without_backups(snapshot(&all)), first, "같은 판 다시 설치가 파일을 바꿨다");
    assert!(read(&all, ".opencode/agents/architect.md").contains("conf 의 이 역할 하네스는 claude 라 미사용 프로필이다"));
    assert_eq!(conf_value(&all, "project.name").as_deref(), Some("Keep Values"));
    assert!(read(&all, ".opencode/agents/pm.md").contains(&format!("model: \"{MODEL}\"")));
    assert!(read(&all, ".claude/agents/architect.md").lines().any(|line| line == "model: \"opus\""));
    lab.commit(&all);
    let update = lab.pm(&all, &["update", "--finish", "--dry-run"]);
    assert_eq!((update.code, update.out.as_str()), (0, format!("{}최신 — 변경 없음.\n", common::dry_kept_install_line(lab.root())).as_str()), "{}", update.err);

    // 기록에서 codex 를 빼면 다음 `--into` 가 codex 판 manifest 절을 깔지 않는다.
    let receipt = read(&all, RECEIPT).replace("    \"codex\",\n    \"agy\"\n", "    \"agy\"\n");
    write(&all, RECEIPT, &receipt);
    assert_eq!(receipt_harnesses(&all), ["claude", "opencode", "agy"]);
    let run = lab.import(&["--into", &shown(&all), "--harness", "claude"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(!read(&all, MANIFEST).contains("@source=templates/codex/"), "{}", read(&all, MANIFEST));
    assert_eq!(receipt_harnesses(&all), ["claude", "opencode", "agy"]);
}

/// opencode 모델: `--opencode-model` 은 카드에 넣고 local.conf 에 적는다. 다른 키는 그대로.
/// Python `test_import_flag_records_opencode_model_in_local_conf`(옮김), R6-02 `import_flag_model_preserves_other_local_conf_keys` 와 같은 판정.
#[test]
fn opencode_model_flag_is_drawn_and_recorded() {
    let lab = Lab::new("imp-model");
    let home = lab.at("oc");
    let run = lab.import(&["--new", &shown(&home), "--harness", "opencode", "--opencode-model", MODEL]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.contains(&format!("✓ {{{{OPENCODE_PRO_MODEL}}}} 치환(--opencode-model '{MODEL}', ")), "{}", run.out);
    assert!(run.out.contains(&format!("✓ local.conf harness.opencode.pro_model 기록 ({MODEL})")));
    assert_eq!(conf_value(&home, "harness.opencode.pro_model").as_deref(), Some(MODEL));
    assert!(read(&home, ".opencode/agents/pm.md").contains(&format!("model: \"{MODEL}\"")));
    assert!(conf_value(&home, "ctx.checkpoint_at_pct").is_some());
}

/// 그리기 누출은 `[중단]` 한 줄과 1, 값을 고친 뒤 같은 `--into` 가 맞춘다. 빈 위임 모델도 같은 꼴.
/// Python `test_into_render_failure_stops_with_one_line_and_rerun_converges`, `test_into_with_empty_delegate_model_stops_like_update`.
#[test]
fn render_failure_stops_with_one_line_and_rerun_converges() {
    let lab = Lab::new("imp-render");
    let home = lab.installed("home", "claude", &["--name", "R"]);
    let conf = read(&home, CONF);
    let h = shown(&home);
    for (line, needle) in [("delegate.architect.reasoning=bogus", "`delegate.architect.reasoning=bogus`"), ("delegate.architect.model=", "`delegate.architect.model=` 가 빈값")] {
        write(&home, CONF, &format!("{conf}{line}\n"));
        let run = lab.import(&["--into", &h, "--harness", "claude", "--name", "R"]);
        assert_eq!(run.code, 1, "{line}: {}", run.out);
        let stops: Vec<&str> = run.err.lines().filter(|text| text.starts_with("[중단]")).collect();
        assert_eq!(stops.len(), 1, "{}", run.err);
        assert!(stops[0].contains(needle) && stops[0].ends_with("고친 뒤 같은 명령을 다시 실행하십시오."), "{}", stops[0]);
        assert!(!run.err.contains("import 미완") && !run.err.contains("Traceback"));
    }
    write(&home, CONF, &conf);
    let run = lab.import(&["--into", &h, "--harness", "claude", "--name", "R"]);
    assert_eq!(run.code, 0, "{}", run.err);
    for entry in std::fs::read_dir(rel(&home, ".claude/agents")).unwrap().flatten() {
        let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
        assert!(operational_tokens(&text).is_empty(), "{}", entry.path().display());
    }
}

/// 도중 실패: `git init` 실패는 N6·1·복사 0(가짜 git, unix), board init 실패는 N5·1·설치 기록 없음, 복사 중 OS 오류는 사유 줄과 N4·1·설치
/// 기록 없음이고 원인을 없앤 뒤 `--into` 가 맞춘다. Python `test_git_init_failure_propagates_nonzero`·`test_git_init_failure_aborts_before_copy`,
/// `test_board_init_failure_propagates_nonzero`(같은 이름 행 둘로 실제 실패).
#[cfg(unix)]
#[test]
fn mid_run_failures_stop_before_the_records() {
    use std::os::unix::fs::PermissionsExt;
    let lab = Lab::new("imp-midrun");
    let fake_git_dir = lab.at("fake-git");
    std::fs::create_dir_all(&fake_git_dir).unwrap();
    let real_git = std::fs::read_link(lab.git_bin.join("git")).unwrap();
    common::fake_exec::write_executable(
        &fake_git_dir.join("git"),
        &format!("#!/bin/sh\nfor a in \"$@\"; do [ \"$a\" = init ] && exit 128; done\nexec '{}' \"$@\"\n", real_git.display()),
    );
    let target = lab.at("gitfail");
    let path = std::env::join_paths([fake_git_dir.clone(), lab.fake_bin.clone()]).unwrap();
    let run = lab.pm_with(lab.root(), lab.root(), &["import", "--new", &shown(&target), "--harness", "claude"], &path, &[]);
    assert_eq!(run.code, 1, "{}", run.err);
    assert!(run.err.contains("오류: git init 비0 종료(128) — import 미완(git repo 없이는 pm board init 의 pre-push 훅이 동작하지 않습니다)."), "{}", run.err);
    assert_eq!(snapshot(&target), Vec::<(String, Vec<u8>)>::new(), "git init 실패 뒤 복사했다");

    let home = lab.repo("initfail");
    write(&home, ".project_manager/areas.md", "# Area Registry\n\n| repo | prefix | owner | area_owner | git | base |\n|---|---|---|---|---|---|\n| initfail | | | | x | main |\n| initfail | | | | y | main |\n");
    let run = lab.import(&["--into", &shown(&home), "--harness", "claude"]);
    assert_eq!(run.code, 1, "{}\n{}", run.out, run.err);
    assert!(run.err.trim_end().ends_with("오류: pm board init 비0 종료(1) — import 미완(local.conf·pm_state 확인 필요)."), "{}", run.err);
    assert!(home.join("CLAUDE.md").is_file(), "board init 은 복사 뒤다");
    assert!(!rel(&home, RECEIPT).exists());

    let copy = lab.repo("copyfail");
    std::fs::create_dir_all(rel(&copy, ".claude/agents")).unwrap();
    std::fs::set_permissions(rel(&copy, ".claude/agents"), std::fs::Permissions::from_mode(0o555)).unwrap();
    let run = lab.import(&["--into", &shown(&copy), "--harness", "claude"]);
    std::fs::set_permissions(rel(&copy, ".claude/agents"), std::fs::Permissions::from_mode(0o755)).unwrap();
    if run.code == 0 {
        return; // root 로 돌면 권한이 막지 않는다.
    }
    assert_eq!(run.code, 1, "{}", run.err);
    assert!(run.err.lines().last().unwrap().starts_with("오류: 복사하지 못한 파일이 ") && run.err.contains("개 있어 설치를 멈췄습니다(board init·설치 기록 전)."), "{}", run.err);
    assert!(!rel(&copy, RECEIPT).exists() && !rel(&copy, CONF).exists());
    let again = lab.import(&["--into", &shown(&copy), "--harness", "claude"]);
    assert_eq!(again.code, 0, "{}", again.err);
    assert_eq!(receipt_harnesses(&copy), ["claude"]);
}

/// Ctrl+C: 오래 도는 채우기 하네스(가짜) 도중 SIGINT 를 보내면 130 과 N8 한 줄이고 설치 기록은 이미 있다. 같은 대상을 `--into` 로 다시
/// 돌리면 맞춰진다(unix).
#[cfg(unix)]
#[test]
fn interrupt_exits_130_and_rerun_converges() {
    let lab = Lab::new("imp-sigint");
    let bin = lab.at("slow-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let marker = lab.at("started");
    // 하네스 설정 반영(R7-05)의 모델 한도 조회는 프로토콜 가짜에 넘기고, 표지는 채우기 부름에서만 만든다.
    let ctx_fake = lab.fake_bin.join("claude");
    common::fake_exec::write_executable(
        &bin.join("claude"),
        &format!("#!/bin/sh\ncase \"$*\" in *--autocompact*) exec '{}' \"$@\" ;; esac\n: > '{}'\nexec /bin/sleep 30\n", ctx_fake.display(), marker.display()),
    );
    let target = lab.at("home");
    let mut cmd = common::hermetic(env!("CARGO_BIN_EXE_pm"), &lab.tmp);
    let user_home = lab.at("user-home");
    cmd.env("HOME", &user_home).env("XDG_CONFIG_HOME", user_home.join(".config")).env("PM_IMPORT_LIVE_HARNESS", "1");
    cmd.env("PATH", std::env::join_paths([bin.clone(), lab.git_bin.clone()]).unwrap());
    cmd.arg("--home").arg(lab.root()).args(["import", "--new", &shown(&target), "--harness", "claude", "--fill", "auto"]).current_dir(lab.root());
    cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    let child = cmd.spawn().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !marker.exists() {
        assert!(std::time::Instant::now() < deadline, "채우기 하네스가 뜨지 않았다");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let killed = std::process::Command::new("/bin/kill").args(["-INT", &child.id().to_string()]).status().unwrap();
    assert!(killed.success());
    let output = child.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(130), "{err}");
    // `--new` 대상은 비지 않았으므로 안내는 `--into` 다(R6-05 F-002). 아래에서 그 명령이 맞춘다.
    assert!(err.trim_end().ends_with(&format!("뒤에 멈췄습니다. `pm import --into {}` 명령으로(나머지 인자는 그대로 두고 --board-submodule·--board-remote 는 빼고) 다시 실행하면 이어서 맞춰집니다.", shown(&target))), "{err}");
    assert!(!err.contains("같은 명령"), "{err}");
    // 채우기 앞의 마지막 차례는 하네스 설정 반영이다(R7-05 가 카드 뒤에 더함).
    assert!(err.contains("오류: 설치 중단(Ctrl+C). 하네스 설정 반영 뒤에 멈췄습니다."), "{err}");
    assert!(rel(&target, RECEIPT).is_file());
    let run = lab.import(&["--into", &shown(&target), "--harness", "claude"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(read(&target, "CLAUDE.md").contains("TODO"));
}

/// `--fill auto` 와 `PM_IMPORT_LIVE_HARNESS=1` 에서 하네스가 제안을 못 내면 TODO 표시를 마친 뒤 N9 와 1(PM 판단 1, "(fail-soft)" 글 없음).
/// 조건이 없으면 manual 과 같다. 채우기 하네스 실행 파일이 없으면 쓰기 전 거절(R6-04 넘김). Python `test_main_auto_without_env_forces_manual`.
#[test]
fn fill_auto_failure_marks_todo_and_exits_one() {
    let lab = Lab::new("imp-fill");
    let plain = lab.at("plain");
    let run = lab.import(&["--new", &shown(&plain), "--harness", "claude", "--fill", "auto"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.contains("stub/미구동") && read(&plain, "CLAUDE.md").contains("TODO"));
    // 하네스 부름은 하네스 설정 반영(R7-05)의 모델 한도 조회(`--autocompact`)뿐이다(채우기 하네스를 띄우지 않았다).
    assert!(lab.harness_calls().iter().all(|call| call.contains(" --autocompact ")), "조건 없이 하네스를 띄웠다: {:?}", lab.harness_calls());

    let home = lab.at("auto");
    let run = lab.import_env(&["--new", &shown(&home), "--harness", "claude", "--fill", "auto"], &[("PM_IMPORT_LIVE_HARNESS", "1")]);
    assert_eq!(run.code, 1, "{}\n{}", run.out, run.err);
    let last = run.err.lines().last().unwrap();
    assert!(last.starts_with("오류: --fill auto 제안을 얻지 못했습니다(하니스 구동 실패 — ") && last.ends_with("). 자유서술 자리는 TODO 로 표시했습니다."), "{last}");
    assert!(!run.out.contains("(fail-soft)") && !run.err.contains("(fail-soft)"));
    assert!(read(&home, "CLAUDE.md").contains("TODO") && rel(&home, RECEIPT).is_file() && rel(&home, ".project_manager/wiki/pm_playbook.local.md").is_file());
    assert!(run.out.contains("✓ import 완료: "));
    assert!(lab.harness_calls().iter().any(|call| call.starts_with("claude ")));

    let missing = lab.at("missing");
    let run = lab.pm_with(lab.root(), lab.root(), &["import", "--new", &shown(&missing), "--harness", "claude", "--fill", "auto", "--fill-harness", "codex"], &lab.path_with(&["claude"]), &[("PM_IMPORT_LIVE_HARNESS", "1")]);
    assert_eq!(run.code, 1, "{}", run.err);
    assert!(run.err.contains("채우기 하네스 codex 실행 파일이 PATH 에 없습니다") && !missing.exists(), "{}", run.err);
}

/// `--board-submodule`: 빈 원격은 뼈대(티켓 틀, 상태 폴더, areas.md, 합치기 규칙 `.gitattributes`)를 올리고 submodule `ignore=all`, 그 원격을
/// 받은 두 번째 홈은 합류, 인라인 board 몫 출하 파일은 깔지 않는다. board 가 아닌·없는 원격은 출하 파일 0 이고 지우라는 안내(PM 판단 2), 1.
/// board 명령은 submodule 을 쓴다. Python `test_empty_remote_scaffolds_and_configures`, `test_empty_remote_areas_scaffold_parses_canonical`,
/// `test_existing_remote_reused_not_reinitialized`, `test_non_board_remote_rejected_wiki_preserved`(복사 전 거절),
/// `test_new_board_submodule_seed_deploys_union`, `test_board_ops_target_submodule`.
#[test]
fn board_submodule_scaffolds_joins_and_refuses() {
    let lab = Lab::new("imp-board");
    let bare = lab.at("board.git");
    git(&lab.tmp, lab.root(), &["init", "-q", "--bare", &shown(&bare)]);
    let first = lab.at("first");
    let run = lab.import(&["--new", &shown(&first), "--harness", "claude", "--name", "H", "--board-submodule", "--board-remote", &shown(&bare)]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(run.out.contains(&format!("✓ board submodule 셋업: .project_manager/board (remote={} · 신규 스캐폴드 커밋+push · ignore=all)", shown(&bare))));
    let board = rel(&first, ".project_manager/board");
    assert!(board.join(".git").exists() && rel(&board, "tickets/_template.md").is_file() && rel(&board, "tickets/README.md").is_file());
    for status in ["open", "claimed", "blocked", "done", "discarded"] {
        assert!(rel(&board, &format!("tickets/{status}")).is_dir(), "{status}");
    }
    let areas = read(&board, "areas.md");
    assert!(areas.contains(&pm_core::areas_rules::areas_header_line()) && areas.contains(&pm_core::areas_rules::areas_separator_line()), "{areas}");
    assert!(read(&first, ".gitmodules").contains(".project_manager/board"));
    board_ignore_is_all(&lab, &first);
    assert!(!rel(&first, ".project_manager/wiki/tickets").exists());
    assert_eq!(common::git_run(&lab.tmp, &bare, &["rev-parse", "--verify", "HEAD"]).code, 0);
    assert!(!run.err.contains("경쟁 삭제"));
    assert_eq!(common::git_run(&lab.tmp, &bare, &["cat-file", "-e", "HEAD:.gitattributes"]).code, 0);
    let attr = git(&lab.tmp, &board, &["check-attr", "merge", "--", "areas.md"]);
    assert!(attr.trim_end().ends_with("merge: union"), "{attr}");
    // 원격에 티켓 하나를 올린 뒤 두 번째 홈은 합류한다.
    write(&board, "tickets/open/T-0042-existing.md", "---\nid: T-0042\n---\nexisting\n");
    write(&board, "areas.md", &format!("{areas}| existing | x | x |\n"));
    git(&lab.tmp, &board, &["add", "-A"]);
    git(&lab.tmp, &board, &["commit", "-q", "-m", "t"]);
    git(&lab.tmp, &board, &["push", "-q", "origin", "HEAD"]);
    let second = lab.at("second");
    let run = lab.import(&["--new", &shown(&second), "--harness", "claude", "--name", "H", "--board-submodule", "--board-remote", &shown(&bare)]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.contains("기존 board 재사용(합류)"));
    assert!(rel(&second, ".project_manager/board/tickets/open/T-0042-existing.md").is_file());
    let listed = lab.pm(&second, &["board", "list"]);
    assert!(listed.out.contains("T-0042") || listed.err.contains("T-0042"), "board 명령이 submodule 을 보지 않는다: {}\n{}", listed.out, listed.err);
    assert!(read(&second, ".project_manager/board/areas.md").contains("existing"));
    board_ignore_is_all(&lab, &second);
    assert!(!rel(&second, ".project_manager/wiki/tickets").exists());
    // board 쓰기 명령도 submodule 을 겨눈다: new 는 draft 로, claim 은 claimed 로 옮긴다.
    let second_board = rel(&second, ".project_manager/board");
    let made = lab.pm(&second, &["board", "new", "Fresh adopter e2e ticket", "--task", "e2e-task"]);
    assert_eq!(made.code, 0, "{}\n{}", made.out, made.err);
    assert!(std::fs::read_dir(rel(&second_board, "tickets/draft")).unwrap().flatten().any(|entry| entry.file_name().to_string_lossy().ends_with(".md")));
    write(&second_board, "tickets/open/T-9001-seed.md", "---\nid: T-9001\ntitle: seed\nstatus: open\nclaimed_by: null\nclaimed_at: null\ncompleted_at: null\ndepends_on: []\nblocks: []\ntouches: []\nestimate: small\ntags: []\n---\n\n# T-9001 — seed\n\n## 목표\nx\n");
    git(&lab.tmp, &second_board, &["add", "-A"]);
    git(&lab.tmp, &second_board, &["commit", "-q", "-m", "seed T-9001"]);
    git(&lab.tmp, &second_board, &["push", "-q", "origin", "HEAD"]);
    let folder = rel(&second, "work/app_1");
    std::fs::create_dir_all(&folder).unwrap();
    git(&lab.tmp, &folder, &["init", "-q"]);
    git(&lab.tmp, &folder, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    git(&lab.tmp, &folder, &["commit", "-q", "--allow-empty", "-m", "task folder"]);
    write(&second, ".project_manager/.local/worktree-leases.json", r#"{"leases": [{"slot": "work/app_1", "repo": "app", "session": "e2e-task", "state": "leased", "role": "work"}], "tasks": [{"name": "e2e-task"}]}"#);
    let claimed = lab.pm(&second, &["board", "claim", "T-9001", "--task", "e2e-task"]);
    assert_eq!(claimed.code, 0, "{}\n{}", claimed.out, claimed.err);
    assert!(rel(&second_board, "tickets/claimed/T-9001-seed.md").exists() && !rel(&second_board, "tickets/open/T-9001-seed.md").exists());

    let other = lab.repo("not-board");
    write(&other, "x.txt", "x\n");
    lab.commit(&other);
    for (remote, needle) in [(shown(&other), "은 유효한 board repo 가 아닙니다"), (shown(&lab.at("no-such.git")), "오류: board remote clone 실패 (rc=")] {
        let target = lab.at(&format!("t-{}", remote.len()));
        let run = lab.import(&["--new", &shown(&target), "--harness", "claude", "--board-submodule", "--board-remote", &remote]);
        assert_eq!(run.code, 1, "{}", run.err);
        assert!(run.err.contains(needle), "{}", run.err);
        assert!(run.err.trim_end().ends_with(&format!("  대상 폴더 {} 을 지우고 다시 실행하세요.", shown(&target))), "{}", run.err);
        // 남는 것은 `.git` 과 비운 임시 자리 폴더뿐이다.
        let left: Vec<(String, Vec<u8>)> = snapshot(&target);
        let expected: Vec<(String, Vec<u8>)> = [".project_manager", ".project_manager/.local", ".project_manager/.local/tmp"].iter().map(|path| (path.to_string(), b"<dir>".to_vec())).collect();
        assert_eq!(left, expected, "출하 파일을 썼다");
        assert!(target.join(".git").exists());
    }
}

/// 설치 뒤 `pm config sync-adapter-config`: 목록의 갈래 글, 손댄 설정 받아들이기(백업, 출하 바이트, 기록, 재승인 안내), 갱신은 손댄 설정을
/// 지키고 알린다. Python `test_sync_adapter_config_list_and_accept_via_pm_config`, `test_sync_adapter_config_list_label_reflects_mode_not_status_alone`,
/// `test_install_records_adapter_baseline_for_laid_down_configs`(R6-03 기록 꼴), R6-06 넘김 `test_pm_update_run_preserves_edited_adapter_config_and_reports`.
#[test]
fn adapter_configs_are_recorded_and_accepted_after_install() {
    let lab = Lab::new("imp-adapter");
    let home = lab.installed("home", "codex", &[]);
    // 어댑터 설정 기록은 깐 두 설정뿐이고, 해시는 판정 방식(content_sha256)으로 출하 원본·깐 파일 모두와 같다.
    let records = adapter_records(&home);
    assert_eq!(records.iter().map(|(path, ..)| path.as_str()).collect::<Vec<_>>(), [".codex/config.toml", ".codex/hooks.json"]);
    for (relpath, sha, version) in &records {
        let shipped = pm_infra::shipped::file(&format!("templates/codex/{relpath}")).unwrap().bytes;
        assert_eq!(sha, &pm_core::adapter_judgment::content_sha256(&shipped), "{relpath}");
        assert_eq!(sha, &pm_core::adapter_judgment::content_sha256(&std::fs::read(rel(&home, relpath)).unwrap()), "{relpath}");
        assert!(!version.is_empty(), "{relpath}");
    }
    let listing = lab.pm(&home, &["config", "sync-adapter-config", "--list"]);
    assert_eq!(listing.code, 0, "{}", listing.err);
    let hooks_line = listing.out.lines().find(|line| line.contains(".codex/hooks.json")).unwrap();
    assert!(hooks_line.contains(" · managed · 최신 (template 과 동일)"), "{hooks_line}");
    assert!(listing.out.lines().any(|line| line.contains(".codex/config.toml") && line.contains("최신 (template 과 동일)")), "{}", listing.out);
    let shipped = read(&home, ".codex/hooks.json");
    write(&home, ".codex/hooks.json", "{\"edited\": true}\n");
    lab.commit(&home);
    let update = lab.pm(&home, &["update", "--finish"]);
    assert_eq!(update.code, 1, "{}\n{}", update.out, update.err);
    assert_eq!(read(&home, ".codex/hooks.json"), "{\"edited\": true}\n");
    assert!(update.err.contains("sync-adapter-config --accept"), "{}", update.err);
    assert!(update.err.contains("managed 어댑터 config가 아직 일치하지 않는다"), "{}", update.err);
    let accepted = lab.pm(&home, &["config", "sync-adapter-config", "--accept", ".codex/hooks.json"]);
    assert_eq!(accepted.code, 0, "{}", accepted.err);
    assert_eq!(read(&home, ".codex/hooks.json"), shipped);
    assert!(accepted.out.contains("/hooks"), "{}", accepted.out);
    let today = common::today_utc();
    assert_eq!(read(&home, &format!(".pm_import_backups/{today}/.codex/hooks.json")), "{\"edited\": true}\n", "받아들이기 전 값을 백업하지 않았다");
    let hooks_sha = adapter_records(&home).into_iter().find(|(path, ..)| path == ".codex/hooks.json").unwrap().1;
    assert_eq!(hooks_sha, pm_core::adapter_judgment::content_sha256(shipped.as_bytes()));
    assert_eq!(lab.pm(&home, &["config", "sync-adapter-config", "--accept", ".codex/nope.json"]).code, 1, "채널 밖 경로를 받아들였다");

    // 두 설정을 모두 "기록과 같지만 출하 원본과 다름" 으로 만들면 목록 표시는 방식에 따라 갈린다.
    let other = lab.installed("label", "codex", &[]);
    let mut receipt = read(&other, RECEIPT);
    for (relpath, body) in [(".codex/hooks.json", "{\"hooks\": {}}\n"), (".codex/config.toml", "sandbox_mode = \"read-only\"\n")] {
        let old = adapter_records(&other).into_iter().find(|(path, ..)| path == relpath).unwrap().1;
        write(&other, relpath, body);
        receipt = receipt.replace(&old, &pm_core::adapter_judgment::content_sha256(body.as_bytes()));
    }
    write(&other, RECEIPT, &receipt);
    let listing = lab.pm(&other, &["config", "sync-adapter-config", "--list"]);
    assert_eq!(listing.code, 0, "{}", listing.err);
    let line_of = |relpath: &str| listing.out.lines().find(|line| line.starts_with("  - ") && line.contains(relpath)).unwrap_or_default().to_string();
    assert!(line_of(".codex/hooks.json").contains("다음 동기가 자동 갱신"), "{}", listing.out);
    let config_line = line_of(".codex/config.toml");
    assert!(config_line.contains("보고 전용") && !config_line.contains("다음 동기가 자동 갱신"), "{}", listing.out);
}

/// 설치 기록 `shipped` 가운데 어댑터 설정 항목(해시와 원본을 함께 가진 것): (경로, sha256, version) 을 경로 순으로(R6-03 기록 꼴).
fn adapter_records(home: &Path) -> Vec<(String, String, String)> {
    use pm_pycompat::pyjson::JValue;
    let JValue::Obj(top) = pm_pycompat::pyjson::loads(&read(home, RECEIPT)).unwrap() else { panic!("설치 기록 꼴") };
    let Some((_, JValue::Obj(shipped))) = top.into_iter().find(|(key, _)| key == "shipped") else { panic!("shipped") };
    let mut out: Vec<(String, String, String)> = shipped
        .into_iter()
        .filter_map(|(path, entry)| {
            let JValue::Obj(fields) = entry else { return None };
            let text = |name: &str| fields.iter().find(|(key, _)| key == name).and_then(|(_, value)| if let JValue::Str(text) = value { Some(text.clone()) } else { None });
            Some((path, text("sha256")?, { text("template")?; text("version").unwrap_or_default() }))
        })
        .collect();
    out.sort();
    out
}

/// `--new` 의 이름 기본값은 대상 폴더 이름이고, 비어 있는 기존 폴더에는 설치한다.
/// Python `test_new_name_defaults_to_dirname`, `test_new_allows_empty_existing_dir`.
#[test]
fn new_name_defaults_to_the_folder_and_empty_folder_is_accepted() {
    let lab = Lab::new("imp-name");
    let dest = lab.at("auto-named-proj");
    std::fs::create_dir_all(&dest).unwrap();
    let run = lab.import(&["--new", &shown(&dest), "--harness", "claude"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(read(&dest, "CLAUDE.md").contains("auto-named-proj"));
}

/// 설치한 홈에서 어댑터 설정 받아들이기가 설치 기록을 쓰지 못하면 1 과 사유이고 "자동 갱신 궤도" 를 말하지 않는다(unix, 기록 폴더 읽기 전용).
/// Python `test_sync_adapter_config_accept_reports_failure_rc_without_success_claim`(기록 자리는 R6-03 설치 기록 `shipped` 항목).
#[cfg(unix)]
#[test]
fn accepting_an_adapter_config_reports_a_record_failure() {
    use std::os::unix::fs::PermissionsExt;
    let lab = Lab::new("imp-accept");
    let home = lab.installed("home", "codex", &["--name", "Failure Adopter"]);
    let receipt = read(&home, RECEIPT);
    // 기록 꼴은 키 정렬·들여쓰기 2 다 — hooks.json 항목(뒤에 AGENTS.md 항목이 온다)을 통째로 빼 기록이 없는 꼴로 둔다.
    let head = "    \".codex/hooks.json\": {\n";
    let start = receipt.find(head).unwrap();
    let end = start + receipt[start..].find("\n    },\n").unwrap() + "\n    },\n".len();
    write(&home, RECEIPT, &format!("{}{}", &receipt[..start], &receipt[end..]));
    assert!(!read(&home, RECEIPT).contains("hooks.json"));
    write(&home, ".codex/hooks.json", "{\"hooks\": {}}\n");
    let place = rel(&home, ".project_manager");
    std::fs::set_permissions(&place, std::fs::Permissions::from_mode(0o555)).unwrap();
    let run = lab.pm(&home, &["config", "sync-adapter-config", "--accept", ".codex/hooks.json"]);
    std::fs::set_permissions(&place, std::fs::Permissions::from_mode(0o755)).unwrap();
    if run.code == 0 && !run.out.contains("자동 갱신 궤도") {
        return; // root 로 돌면 권한이 막지 않는다.
    }
    assert_eq!(run.code, 1, "{}\n{}", run.out, run.err);
    assert!(run.err.contains("설치 기록을 쓰지 못했다") && !run.out.contains("자동 갱신 궤도"), "{}\n{}", run.out, run.err);
}

/// `--new` 의 복사 실패(N4) 글은 되는 다시 실행 명령(`pm import --into <대상>`)을 알린다: git init 뒤 `CLAUDE.md` 자리에 폴더를 만드는 가짜
/// git 으로 N4 를 내고, 같은 `--new` 는 비지 않은 폴더라 1 이며, 그 폴더를 지운 뒤 안내한 `--into` 가 0 으로 끝나 설치 기록이 생긴다
/// (R6-05 F-002, unix).
#[cfg(unix)]
#[test]
fn new_target_stop_lines_name_the_into_rerun() {
    let lab = Lab::new("imp-rerun");
    let fake_git_dir = lab.at("fake-git");
    std::fs::create_dir_all(&fake_git_dir).unwrap();
    let real_git = std::fs::read_link(lab.git_bin.join("git")).unwrap();
    common::fake_exec::write_executable(
        &fake_git_dir.join("git"),
        &format!(
            "#!/bin/sh\nlast=''\ninit=0\nfor a in \"$@\"; do [ \"$a\" = init ] && init=1; last=$a; done\n'{}' \"$@\"\nrc=$?\n[ $init = 1 ] && [ $rc = 0 ] && /bin/mkdir \"$last/CLAUDE.md\"\nexit $rc\n",
            real_git.display()
        ),
    );
    let target = lab.at("home");
    let t = shown(&target);
    let path = std::env::join_paths([fake_git_dir.clone(), lab.fake_bin.clone()]).unwrap();
    let run = lab.pm_with(lab.root(), lab.root(), &["import", "--new", &t, "--harness", "claude"], &path, &[]);
    assert_eq!(run.code, 1, "{}\n{}", run.out, run.err);
    let last = run.err.lines().last().unwrap();
    // 복사는 `CLAUDE.md` 에서 멈춘다(홈에 진입 스크립트를 두지 않는다, T-1181).
    assert!(last.starts_with("오류: 복사하지 못한 파일이 1개 있어 설치를 멈췄습니다(board init·설치 기록 전)."), "{last}");
    assert!(last.contains(&format!("`pm import --into {t}`")) && !last.contains("같은 명령"), "{last}");
    assert!(!rel(&target, RECEIPT).exists());
    // 같은 명령은 되지 않는다(비지 않은 폴더).
    std::fs::remove_dir(rel(&target, "CLAUDE.md")).unwrap();
    let same = lab.import(&["--new", &t, "--harness", "claude"]);
    assert_eq!(same.code, 1);
    assert!(same.err.contains("오류: --new 대상이 비어있지 않습니다: "), "{}", same.err);
    // 안내한 명령은 된다.
    let into = lab.import(&["--into", &t, "--harness", "claude"]);
    assert_eq!(into.code, 0, "{}\n{}", into.out, into.err);
    assert_eq!(receipt_harnesses(&target), ["claude"]);
    assert!(read(&target, "CLAUDE.md").contains("home"));
}

/// git init 동안 pm 만 SIGINT 를 받으면 board 원격을 건드리기 전에 130 으로 끝난다: 원격에 커밋이 없고 대상에 `.gitmodules`·board 자리가
/// 없다. 멈춤 글(N8)은 `--into` 다시 실행을 알리고 그 명령이 0 으로 끝난다(R6-05 F-004·F-002, unix).
#[cfg(unix)]
#[test]
fn interrupt_after_git_init_does_not_touch_the_board_remote() {
    let lab = Lab::new("imp-sigboard");
    let fake_git_dir = lab.at("fake-git");
    std::fs::create_dir_all(&fake_git_dir).unwrap();
    let marker = lab.at("init-started");
    let real_git = std::fs::read_link(lab.git_bin.join("git")).unwrap();
    common::fake_exec::write_executable(
        &fake_git_dir.join("git"),
        &format!(
            "#!/bin/sh\nfor a in \"$@\"; do if [ \"$a\" = init ]; then : > '{}'; /bin/sleep 3; break; fi; done\nexec '{}' \"$@\"\n",
            marker.display(),
            real_git.display()
        ),
    );
    let remote = lab.at("board.git");
    common::git(&lab.tmp, lab.root(), &["init", "-q", "--bare", &shown(&remote)]);
    let target = lab.at("home");
    let t = shown(&target);
    let mut cmd = common::hermetic(env!("CARGO_BIN_EXE_pm"), &lab.tmp);
    let user_home = lab.at("user-home");
    cmd.env("HOME", &user_home).env("XDG_CONFIG_HOME", user_home.join(".config"));
    cmd.env("PATH", std::env::join_paths([fake_git_dir.clone(), lab.fake_bin.clone()]).unwrap());
    cmd.arg("--home").arg(lab.root());
    cmd.args(["import", "--new", &t, "--harness", "claude", "--board-submodule", "--board-remote", &shown(&remote)]).current_dir(lab.root());
    cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    let child = cmd.spawn().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !marker.exists() {
        assert!(std::time::Instant::now() < deadline, "git init 이 뜨지 않았다");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let killed = std::process::Command::new("/bin/kill").args(["-INT", &child.id().to_string()]).status().unwrap();
    assert!(killed.success());
    let output = child.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&output.stderr);
    let out = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(130), "{out}\n{err}");
    assert!(!out.contains("board submodule 셋업"), "{out}");
    let head = common::git_run(&lab.tmp, &remote, &["rev-parse", "--verify", "HEAD"]);
    assert_ne!(head.code, 0, "원격에 커밋이 생겼다");
    assert!(!rel(&target, ".gitmodules").exists() && !rel(&target, ".project_manager/board").exists());
    let last = err.trim_end().lines().last().unwrap();
    assert!(last.starts_with("오류: 설치 중단(Ctrl+C). 대상 폴더 만들기(git init) 뒤에 멈췄습니다. ") && last.contains(&format!("`pm import --into {t}`")), "{err}");
    let into = lab.import(&["--into", &t, "--harness", "claude"]);
    assert_eq!(into.code, 0, "{}\n{}", into.out, into.err);
    assert_eq!(receipt_harnesses(&target), ["claude"]);
}

/// 같은 날 백업 자리가 차 있으면 `--into` 계획 줄 `[backup+copy] … (→ ….gitignore.1)` 이 실제로 쓰는 자리를 적고, 그 자리에 덮기 전 글이
/// 있으며 앞 백업은 그대로다(R6-05 F-005, Python `test_install_backup_plan_line_names_the_path_actually_written`).
#[test]
fn into_backup_plan_line_names_the_free_slot() {
    let lab = Lab::new("imp-backup-slot");
    let home = lab.installed("home", "claude", &["--name", "Home"]);
    write(&home, ".claude/.gitignore", "scratch/\n");
    let today = common::today_utc();
    let earlier = format!(".pm_import_backups/{today}/.claude/.gitignore");
    write(&home, &earlier, "earlier backup\n");
    let run = lab.import(&["--into", &shown(&home), "--harness", "claude", "--fill", "manual"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    let target = shown(&rel(&home, ".claude/.gitignore"));
    let planned: Vec<&str> = run
        .out
        .lines()
        .filter_map(|line| line.strip_prefix("  [backup+copy] "))
        .filter_map(|rest| rest.split_once("  (→ "))
        .filter(|(path, _)| *path == target)
        .map(|(_, slot)| slot.trim_end_matches(')'))
        .collect();
    assert_eq!(planned, [format!("{earlier}.1")], "{}", run.out);
    assert_eq!(read(&home, &format!("{earlier}.1")), "scratch/\n");
    assert_eq!(read(&home, &earlier), "earlier backup\n");
}
