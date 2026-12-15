//! 하네스별 홈의 갱신(R6-06 수정 F-002 의 단언 다시 맞대기로 채운 것): codex·opencode 홈에서 `@render @source` 산출물이 토큰 없이
//! 그려지고(Python `test_pm_update_renders_toml_adapter`·`test_render_with_source_marker_renders_operational_tokens`·
//! `test_self_update_propagates_opencode_adapters_from_templates_source`), 낡은 opencode 평탄 명령 사본 하나만 다시 계획되며
//! (`test_pm_update_plan_generates_and_updates_flat_command_copies`), `@source` 로 옮겨 놓는 훅 파일과 domain 틀이 출하 바이트로 놓이고
//! (`test_self_update_propagates_engine_safety_hook_via_source_remap`·`test_domain_template_planned_as_managed`), claude 카드 effort 가
//! conf 값이고 허용집합 밖 값은 쓰기 전에 멈추며(`test_apply_writes_claude_card_effort_and_stops_outside_ladder`), 추가 하네스 구획의
//! 렌더물·엔진 행이 같은 갱신으로 오고 구획은 한 번 다시 써진 뒤 조용하다(`test_added_harness_*` 셋).

mod common;

use common::git;
use common::update_home::{rel_shown, write, UpdateHome, CONF, MANIFEST};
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
    assert!(first.out.contains(&format!("  [render] {}\n", rel_shown(".opencode/agents/pm.md"))), "{}", first.out);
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
    assert_eq!(plan_lines(&preview.out), [format!("  [render] {}", rel_shown(command))], "{}", preview.out);
    assert_eq!(opencode.pm(&["update", "--finish"]).code, 0);
    assert_eq!(opencode.read(command), drawn);
    // `core.autocrlf=true` 체크아웃 흉내: git 이 추적하는 UTF-8 글 파일을 모두 CRLF 로 바꿔도 다음 갱신은 계획 줄이 없다(K5).
    opencode.commit();
    for rel in git(&opencode.tmp, &opencode.home, &["ls-files"]).lines() {
        let bytes = std::fs::read(opencode.path(rel)).unwrap();
        if let Ok(text) = String::from_utf8(bytes) {
            write(&opencode.path(rel), text.replace("\r\n", "\n").replace('\n', "\r\n").as_bytes());
        }
    }
    assert_eq!(opencode.pm(&["update", "--finish"]).out, UNCHANGED);

    // codex: TOML 카드도 그린다(복사로 새지 않는다).
    let codex = UpdateHome::build("update-codex", CONF, "codex", &[], "");
    let first = codex.pm(&["update", "--finish"]);
    assert_eq!(first.code, 0, "{}", first.err);
    let toml = ".codex/agents/developer.toml";
    assert!(first.out.contains(&format!("  [render] {}\n", rel_shown(toml))), "{}", first.out);
    assert!(!codex.read(toml).contains("{{"), "{}", codex.read(toml));

    // claude: `@source` 로 옮겨 놓는 훅 파일은 출하 바이트, 카드 effort 는 conf 값, 허용집합 밖 값은 쓰기 전에 멈춘다.
    let conf = |reasoning: &str| format!("{CONF}delegate.architect.harness=claude\ndelegate.architect.model=opus\ndelegate.architect.reasoning={reasoning}\n");
    let claude = UpdateHome::new("update-claude-effort", &conf("max"));
    assert_eq!(claude.pm(&["update", "--finish"]).code, 0);
    let hook = ".claude/ctx_stop_hook.sh";
    assert_eq!(std::fs::read(claude.path(hook)).unwrap(), shipped_bytes("claude_code", hook));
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
    assert!(preview.out.contains(&format!("  [render] {}\n", rel_shown(card))), "{}", preview.out);
    assert!(!added.path(card).exists(), "미리보기가 카드를 썼다");
    let run = added.pm(&["update", "--finish"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(line_of(&added.read(card), "model:"), "model: \"sonnet\"");
    assert_eq!(std::fs::read(added.path(hook)).unwrap(), shipped_bytes("claude_code", hook));
    let manifest = added.read(MANIFEST);
    let rebuilt = manifest.split(ADDED_HARNESS_MANIFEST_BEGIN).nth(1).expect("구획");
    assert!(rebuilt.contains(&format!("{hook}    @target-owned    @source=templates/claude_code/{hook}\n")), "{manifest}");
    added.commit();
    assert_eq!(added.pm(&["update", "--finish"]).out, UNCHANGED);
    assert_eq!(added.read(MANIFEST), manifest, "구획을 매 실행 다시 쓴다");
    write(&added.path(".project_manager/local.conf"), model_conf("opus").as_bytes());
    let redraw = added.pm(&["update", "--finish"]);
    assert_eq!(plan_lines(&redraw.out), [format!("  [render] {}", rel_shown(card))], "{}", redraw.out);
    assert_eq!(line_of(&added.read(card), "model:"), "model: \"opus\"");
}
