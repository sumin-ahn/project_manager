//! 하네스별 홈의 갱신(R6-06 수정 F-002 의 단언 다시 맞대기로 채운 것): codex·opencode 홈에서 `@render @source` 산출물이 토큰 없이
//! 그려지고(Python `test_pm_update_renders_toml_adapter`·`test_render_with_source_marker_renders_operational_tokens`·
//! `test_self_update_propagates_opencode_adapters_from_templates_source`), 낡은 opencode 평탄 명령 사본 하나만 다시 계획되며
//! (`test_pm_update_plan_generates_and_updates_flat_command_copies`), `@source` 로 옮겨 놓는 파일과 domain 틀이 출하 바이트로 놓이고
//! (`test_self_update_propagates_engine_safety_hook_via_source_remap`·`test_domain_template_planned_as_managed`), claude 카드 effort 가
//! conf 값이고 허용집합 밖 값은 쓰기 전에 멈추며(`test_apply_writes_claude_card_effort_and_stops_outside_ladder`), 추가 하네스 구획의
//! 렌더물·엔진 행이 같은 갱신으로 오고 구획은 한 번 다시 써진 뒤 조용하다(`test_added_harness_*` 셋).

use crate::{common, import_support};

use common::git;
use common::update_home::{write, UpdateHome, CONF, MANIFEST};
use import_support::{drop_harness, matching_newlines, read, receipt_harnesses, rel, snapshot, Lab, RECEIPT};
use pm_core::install_rules::Weight;
use pm_core::manifest_rules::{ADDED_HARNESS_MANIFEST_BEGIN, ADDED_HARNESS_MANIFEST_END};
use pm_infra::shipped::template_files;

const UNCHANGED: &str = "최신 — 변경 없음.\n";

fn shipped_bytes(template_dir: &str, rel: &str) -> &'static [u8] {
    template_files(template_dir, Weight::Full).unwrap().into_iter().find(|(path, _)| path == rel).unwrap_or_else(|| panic!("출하본에 {rel} 없음")).1.bytes
}

fn plan_lines(out: &str) -> Vec<&str> {
    out.lines().filter(|line| line.starts_with("  [")).collect()
}

fn line_of<'a>(text: &'a str, key: &str) -> &'a str {
    text.lines().find(|line| line.starts_with(key)).unwrap_or_else(|| panic!("{key} 줄 없음: {text}"))
}

#[test]
fn harness_homes_render_copy_and_added_blocks() {
    // opencode: `@render @source` 카드·명령이 토큰 없이 놓이고, 낡은 명령 사본 하나만 다시 계획된다. domain 틀은 출하 바이트.
    let opencode = UpdateHome::build("update-opencode", CONF, "opencode", &[], "");
    let first = opencode.pm(&["update", "--finish"]);
    assert_eq!(first.code, 0, "{}", first.err);
    assert!(first.out.contains(&format!("  [render] {}\n", ".opencode/agents/pm.md")), "{}", first.out);
    for rel in [".opencode/agents/pm.md", ".opencode/command/pm-bootstrap.md"] {
        assert!(!opencode.read(rel).contains("{{"), "{rel}: {}", opencode.read(rel));
    }
    let domain = ".project_manager/wiki/domain/_template.md";
    assert_eq!(std::fs::read(opencode.path(domain)).unwrap(), shipped_bytes("opencode", domain));
    opencode.commit();
    let command = ".opencode/command/pm-bootstrap.md";
    let drawn = opencode.read(command);
    write(&opencode.path(command), b"stale\n");
    let preview = opencode.pm(&["update", "--finish", "--dry-run"]);
    assert_eq!(plan_lines(&preview.out), [format!("  [render] {}", command)], "{}", preview.out);
    assert_eq!(opencode.pm(&["update", "--finish"]).code, 0);
    assert_eq!(opencode.read(command), drawn);
    // `core.autocrlf=true` 체크아웃 흉내: git 이 추적하는 UTF-8 글 파일을 모두 CRLF 로 바꿔도 다음 갱신은 계획 줄이 없다(K5).
    opencode.commit();
    git(&opencode.tmp, &opencode.home, &["config", "core.autocrlf", "true"]);
    for rel in git(&opencode.tmp, &opencode.home, &["ls-files"]).lines() {
        let bytes = std::fs::read(opencode.path(rel)).unwrap();
        if let Ok(text) = String::from_utf8(bytes) {
            write(&opencode.path(rel), text.replace("\r\n", "\n").replace('\n', "\r\n").as_bytes());
        }
    }
    assert_eq!(opencode.pm(&["update", "--finish"]).out, format!("{}{UNCHANGED}", opencode.install_lines(&["update", "--finish"])));

    // codex: TOML 카드도 그린다(복사로 새지 않는다).
    let codex = UpdateHome::build("update-codex", CONF, "codex", &[], "");
    let first = codex.pm(&["update", "--finish"]);
    assert_eq!(first.code, 0, "{}", first.err);
    let toml = ".codex/agents/developer.toml";
    assert!(first.out.contains(&format!("  [render] {}\n", toml)), "{}", first.out);
    assert!(!codex.read(toml).contains("{{"), "{}", codex.read(toml));

    // claude: `@source` 로 옮겨 놓는 파일은 출하 바이트, 카드 effort 는 conf 값, 허용집합 밖 값은 쓰기 전에 멈춘다.
    let conf = |reasoning: &str| format!("{CONF}delegate.architect.harness=claude\ndelegate.architect.model=opus\ndelegate.architect.reasoning={reasoning}\n");
    let claude = UpdateHome::new("update-claude-effort", &conf("max"));
    assert_eq!(claude.pm(&["update", "--finish"]).code, 0);
    let moved = ".claude/.gitignore";
    assert_eq!(std::fs::read(claude.path(moved)).unwrap(), shipped_bytes("claude_code", moved));
    let card = ".claude/agents/architect.md";
    assert_eq!(line_of(&claude.read(card), "effort:"), "effort: \"max\"");
    claude.commit();
    write(&claude.path(".project_manager/local.conf"), conf("ultra").as_bytes());
    claude.refused(&["update", "--finish"], "[중단] 갱신을 마치지 못했습니다: ");
    let refused = claude.pm(&["update", "--finish"]);
    assert!(refused.err.contains("delegate.architect.reasoning=ultra"), "{}", refused.err);
    assert_eq!(line_of(&claude.read(card), "effort:"), "effort: \"max\"");

    // 추가 하네스: codex 홈에 claude 구획(렌더물 행만 남은 옛 구획). 한 번의 갱신이 카드를 conf 값으로 그리고 구획의 엔진 행을 옮기며 구획을
    // 출하본으로 다시 쓴다. 두 번째는 조용하고, conf 를 바꾸면 카드만 다시 그린다.
    let block = format!("\n{ADDED_HARNESS_MANIFEST_BEGIN}\n.claude/agents    @render @target-owned\n{ADDED_HARNESS_MANIFEST_END}\n");
    let model_conf = |model: &str| format!("{CONF}delegate.developer.harness=claude\ndelegate.developer.model={model}\n");
    let added = UpdateHome::build("update-added", &model_conf("sonnet"), "codex", &["claude"], &block);
    let preview = added.pm(&["update", "--finish", "--dry-run"]);
    let card = ".claude/agents/developer.md";
    assert!(preview.out.contains(&format!("  [render] {}\n", card)), "{}", preview.out);
    assert!(!added.path(card).exists(), "미리보기가 카드를 썼다");
    let run = added.pm(&["update", "--finish"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(line_of(&added.read(card), "model:"), "model: \"sonnet\"");
    assert_eq!(std::fs::read(added.path(moved)).unwrap(), shipped_bytes("claude_code", moved));
    let manifest = added.read(MANIFEST);
    let rebuilt = manifest.split(ADDED_HARNESS_MANIFEST_BEGIN).nth(1).expect("구획");
    assert!(rebuilt.contains(&format!("{moved}    @target-owned    @source=templates/claude_code/{moved}\n")), "{manifest}");
    added.commit();
    assert_eq!(added.pm(&["update", "--finish"]).out, format!("{}{UNCHANGED}", added.install_lines(&["update", "--finish"])));
    assert_eq!(added.read(MANIFEST), manifest, "구획을 매 실행 다시 쓴다");
    write(&added.path(".project_manager/local.conf"), model_conf("opus").as_bytes());
    let redraw = added.pm(&["update", "--finish"]);
    assert_eq!(plan_lines(&redraw.out), [format!("  [render] {}", card)], "{}", redraw.out);
    assert_eq!(line_of(&added.read(card), "model:"), "model: \"opus\"");
}

/// Python `test_pm_update.py::test_apply_renders_every_render_change_before_writing` — 갱신은 그릴 카드를 모두 그린 뒤에만 쓴다. 차례로 마지막
/// 카드(researcher)의 추론 값이 허용값 밖이면, 모델 값이 바뀌어 다시 그려야 하는 앞 카드들도 바뀌지 않은 채 멈춘다(앞 카드만 새 값인 반쪽
/// 트리가 남지 않는다).
#[test]
fn update_renders_every_card_before_writing_any() {
    let profiles = ["architect", "code-reviewer", "developer", "researcher"];
    let conf = |model: &str, researcher: &str| {
        let mut text = CONF.to_string();
        for profile in profiles {
            let reasoning = if profile == "researcher" { researcher } else { "high" };
            text.push_str(&format!("delegate.{profile}.harness=claude\ndelegate.{profile}.model={model}\ndelegate.{profile}.reasoning={reasoning}\n"));
        }
        text
    };
    let home = UpdateHome::new("update-render-all", &conf("opus", "high"));
    assert_eq!(home.pm(&["update", "--finish"]).code, 0);
    home.commit();
    let cards: Vec<String> = profiles.iter().map(|profile| format!(".claude/agents/{profile}.md")).collect();
    let settled: Vec<String> = cards.iter().map(|card| home.read(card)).collect();
    assert!(settled.iter().all(|text| line_of(text, "model:") == "model: \"opus\""), "{settled:?}");
    write(&home.path(".project_manager/local.conf"), conf("sonnet", "ultra").as_bytes());
    home.refused(&["update", "--finish"], "[중단] 갱신을 마치지 못했습니다: ");
    let refused = home.pm(&["update", "--finish"]);
    assert!(refused.err.contains("delegate.researcher.reasoning=ultra"), "{}", refused.err);
    assert_eq!(cards.iter().map(|card| home.read(card)).collect::<Vec<_>>(), settled, "앞 카드가 새 값으로 쓰였다");
    // 허용값으로 고치면 카드 넷이 모두 새 모델로 그려진다(위 멈춤이 그릴 것이 없어서가 아니다).
    write(&home.path(".project_manager/local.conf"), conf("sonnet", "high").as_bytes());
    assert_eq!(home.pm(&["update", "--finish"]).code, 0);
    assert!(cards.iter().all(|card| line_of(&home.read(card), "model:") == "model: \"sonnet\""));
}

/// 갱신은 설치 기록의 하네스만 맞춘다. 기록에서 하나를 빼고 갱신한 홈의 엔진 파일과 manifest 는 남은 하네스만 새로 깐 홈과 같고(낡은 글도
/// 되돌린다), 뺀 하네스의 설정은 남으며 엔진 전용 파일은 지워진다. 두 번째 갱신은 조용하다.
#[test]
fn removing_a_harness_leaves_engine_files_like_a_new_home() {
    let lab = Lab::new("update-remove");
    // (하네스, 그 하네스만 쓰는 엔진 파일, 남는 설정)
    let owned = [
        ("claude", ".claude/.gitignore", ".claude/settings.json"),
        ("opencode", ".opencode/plugins/git-check.js", ".opencode/opencode.jsonc"),
        ("codex", ".codex/rules/default.rules", ".codex/config.toml"),
    ];
    let stale = ".project_manager/wiki/pm_role.md";
    for installed in ["claude,codex", "claude,opencode,codex"] {
        for (removed, engine, config) in owned.iter().filter(|(name, _, _)| installed.split(',').any(|found| found == *name)) {
            let left: Vec<&str> = installed.split(',').filter(|name| name != removed).collect();
            let case = format!("{installed} - {removed}");
            let tag = format!("{}-{removed}", installed.replace(',', "-"));
            let home = lab.installed(&format!("{tag}-home"), installed, &["--name", "Same"]);
            let fresh = lab.installed(&format!("{tag}-fresh"), &left.join(","), &["--name", "Same"]);
            let original = read(&home, stale);
            import_support::write(&home, stale, &matching_newlines("stale\n", original.as_bytes()));
            drop_harness(&home, removed);
            assert_eq!(receipt_harnesses(&home), left, "{case}");
            lab.commit(&home);
            let run = lab.pm(&home, &["update", "--finish"]);
            assert_eq!(run.code, 0, "{case}: {}", run.err);
            assert!(!rel(&home, engine).exists() && rel(&home, config).is_file(), "{case}: {}", run.out);
            let manifest = read(&fresh, MANIFEST);
            assert_eq!(read(&home, MANIFEST), manifest, "{case}");
            let rows = pm_core::manifest_rules::parse_manifest_text(&manifest);
            let paths: Vec<&str> = rows.iter().map(|row| row.path.as_str()).collect();
            let engine_files = |home: &std::path::Path| -> Vec<(String, Vec<u8>)> {
                snapshot(home).into_iter().filter(|(path, bytes)| bytes != b"<dir>" && pm_core::manifest_rules::path_owned_by(path, &paths)).collect()
            };
            let expected = engine_files(&fresh);
            assert!(expected.iter().any(|(path, _)| path == stale));
            let found = engine_files(&home);
            let names = |files: &[(String, Vec<u8>)]| files.iter().map(|(path, _)| path.clone()).collect::<Vec<_>>();
            assert_eq!(names(&found), names(&expected), "{case}");
            for ((path, bytes), (_, wanted)) in found.iter().zip(&expected) {
                assert!(bytes == wanted, "{case}: {path} 가 새로 깐 홈과 다르다");
            }
            assert!(!read(&home, RECEIPT).contains(&format!("\"{engine}\"")), "{case}: 지운 파일이 기록에 남았다");
            lab.commit(&home);
            let again = lab.pm(&home, &["update", "--finish"]);
            assert!(again.out.ends_with(UNCHANGED), "{case}: {}", again.out);
        }
    }
}
