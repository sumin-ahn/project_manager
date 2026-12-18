//! 출하 하네스 설정의 삭제 거부 규칙과 임시 폴더 지우기 허용·안내(T-1164 불변식 5, DoD 1·3).
//!
//! 세 하네스의 출하 `rm` 거부는 그대로이고, Claude Code 출하 설정에는 `pm clean-tmp` 허용 한 줄만 더해졌으며 `rm` 을 여는 허용 줄이
//! 없다. 출하 원칙 문서 셋은 지우는 명령을 말한다. 저장소의 `templates/` 를 읽는다. Python 판에 대응 시험이 없다(새 동작).

use pm_core::jsonc::{mask_jsonc_comments, strip_jsonc_trailing_commas};
use pm_infra::harness::contract::{opencode_runtime_role_config, OPENCODE_AGENT};
use pm_pycompat::pyjson::{loads, JValue};
use std::path::PathBuf;

const CLAUDE_DENY: [&str; 5] =
    ["Bash(rm *)", "Bash(git push --force *)", "Bash(git push -f *)", "Bash(git reset --hard *)", "Bash(git clean -f *)"];
const CLEAN_TMP_ALLOW: &str = "Bash(.project_manager/bin/pm clean-tmp *)";
const OPENCODE_CARDS: [&str; 6] = ["architect", "code-reviewer", "developer-hard", "developer", "pm", "researcher"];

fn templates() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("templates")
}

fn read(parts: &[&str]) -> String {
    let path = parts.iter().fold(templates(), |path, part| path.join(part));
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn strings(value: Option<&JValue>) -> Vec<String> {
    match value {
        Some(JValue::Arr(items)) => items.iter().map(|item| item.as_str().unwrap().to_string()).collect(),
        other => panic!("배열 아님: {other:?}"),
    }
}

#[test]
fn shipped_rm_refusals_stay_and_only_clean_tmp_is_allowed() {
    // Claude Code: deny 5줄 그대로, allow 에 clean-tmp 줄 하나, `Bash(rm` 으로 시작하는 allow 없음.
    let claude = loads(&read(&["claude_code", ".claude", "settings.json"])).unwrap();
    let permissions = claude.get("permissions").unwrap();
    assert_eq!(strings(permissions.get("deny")), CLAUDE_DENY);
    let allow = strings(permissions.get("allow"));
    assert_eq!(allow.iter().filter(|rule| *rule == CLEAN_TMP_ALLOW).count(), 1, "{allow:?}");
    assert!(allow.iter().all(|rule| !rule.starts_with("Bash(rm")), "{allow:?}");

    // Codex: `rm` 접두 규칙이 forbidden.
    let rules = read(&["codex", ".codex", "rules", "default.rules"]);
    let rm_rule = rules.split("prefix_rule(").find(|block| block.contains("pattern = [\"rm\"]")).expect("rm 규칙");
    assert!(rm_rule.contains("decision = \"forbidden\""), "{rm_rule}");

    // OpenCode: 프로젝트 설정, 카드 6장, 엔진 실행 역할 설정의 `"rm *": "deny"`.
    let project = loads(&strip_jsonc_trailing_commas(&mask_jsonc_comments(&read(&["opencode", ".opencode", "opencode.jsonc"])))).unwrap();
    let bash = project.get("permission").and_then(|permission| permission.get("bash")).unwrap();
    assert_eq!(bash.get("rm *").and_then(JValue::as_str), Some("deny"));
    for card in OPENCODE_CARDS {
        let text = read(&["opencode", ".opencode", "agents", &format!("{card}.md")]);
        let front = text.split("\n---").next().unwrap();
        assert!(front.lines().any(|line| line.trim() == "\"rm *\": deny"), "{card}");
    }
    for (role, _) in OPENCODE_AGENT {
        let config = opencode_runtime_role_config(role).unwrap();
        assert!(config.contains("\"rm *\":\"deny\""), "{role}: {config}");
    }

    // 출하 원칙 문서 셋이 지우는 명령을 말한다.
    for target in ["claude_code", "codex", "opencode"] {
        let role = read(&[target, ".project_manager", "wiki", "pm_role.md"]);
        assert!(role.contains("`.project_manager/bin/pm clean-tmp <경로>…`"), "{target}");
    }
}
