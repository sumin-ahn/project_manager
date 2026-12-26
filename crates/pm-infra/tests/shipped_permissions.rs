//! 출하 하네스 설정의 삭제 거부 규칙과 임시 폴더 지우기 허용·안내(T-1164 불변식 5, DoD 1·3).
//!
//! 세 하네스의 출하 `rm` 거부는 그대로이고, Claude Code 출하 설정의 허용은 `pm *` 한 줄이 PM 명령을 덮으며 `rm`·Python
//! 을 여는 허용 줄이 없다. 출하 원칙 문서 셋은 지우는 명령을 말한다. 저장소의 `templates/` 를 읽는다. 이 첫 시험은 Python 판에 대응 시험이 없다(새 동작).
//! 뒤의 OpenCode 출하 설정 시험은 Python 시험을 옮긴 것이다(T-1160 R9-04).

use pm_core::jsonc::{mask_jsonc_comments, strip_jsonc_trailing_commas};
use pm_infra::harness::contract::{opencode_runtime_role_config, OPENCODE_AGENT};
use pm_pycompat::pyjson::{loads, JValue};
use std::path::PathBuf;

const CLAUDE_DENY: [&str; 5] =
    ["Bash(rm *)", "Bash(git push --force *)", "Bash(git push -f *)", "Bash(git reset --hard *)", "Bash(git clean -f *)"];
const PM_ALLOW: &str = "Bash(pm *)";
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
    // Claude Code: deny 5줄 그대로, allow 에 `pm` 줄 정확히 하나(clean-tmp 를 덮는다), `Bash(rm`·Python 도구로 시작하는 allow 없음.
    let claude = loads(&read(&["claude_code", ".claude", "settings.json"])).unwrap();
    let permissions = claude.get("permissions").unwrap();
    assert_eq!(strings(permissions.get("deny")), CLAUDE_DENY);
    let allow = strings(permissions.get("allow"));
    assert_eq!(allow.iter().filter(|rule| *rule == PM_ALLOW).count(), 1, "{allow:?}");
    assert!(allow.iter().all(|rule| !["Bash(rm", "Bash(python", "Bash(py ", "Bash(pip"].iter().any(|head| rule.starts_with(head))), "{allow:?}");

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
        let role = pm_infra::shipped::file(&format!("templates/{target}/.project_manager/wiki/pm_role.md")).unwrap().text().unwrap();
        assert!(role.contains("`pm clean-tmp <경로>…`"), "{target}");
    }
}

/// 묻지 않고 허용하는 git 은 읽기와 `fetch` 뿐이다. 손 git 의 쓰기는 훅이 막고 `pm` 명령이 대신한다.
#[test]
fn only_reading_git_is_allowed_without_asking() {
    let writes = |words: &[String]| words[0] == "git" && words.get(1).is_some_and(|sub| sub == "pull" || pm_core::git_policy::hand_git(sub, &["x".to_string()]).is_some());
    let claude = loads(&read(&["claude_code", ".claude", "settings.json"])).unwrap();
    let allow = strings(claude.get("permissions").unwrap().get("allow"));
    let commands = allow.iter().filter_map(|rule| rule.strip_prefix("Bash(")).map(|rule| rule.split([' ', ')']).map(str::to_string).collect::<Vec<_>>());
    let allowed: Vec<Vec<String>> = commands.filter(|words| words[0] == "git").collect();
    assert!(allowed.iter().all(|words| !writes(words)), "{allowed:?}");
    for read in ["status", "log", "diff", "ls-remote"] {
        assert!(allowed.iter().any(|words| words[1] == read), "{read}");
    }
    let rules = read(&["codex", ".codex", "rules", "default.rules"]);
    let mut reads = Vec::new();
    for block in rules.split("prefix_rule(").skip(1).filter(|block| block.contains("decision = \"allow\"")) {
        let cells = rule_cells(&bracket_list(block, "pattern"));
        if cells[0] == ["git"] {
            assert!(cells[1].iter().all(|sub| !writes(&["git".to_string(), sub.clone()])), "{cells:?}");
            reads.extend(cells[1].clone());
        }
    }
    assert_eq!(reads, ["status", "log", "diff", "show", "fetch"]);
}

/// Codex 규칙의 `prefix_rule(` 묶음마다 `match` 예시의 argv 가 `pattern` 앞부분과 맞고 `not_match` 는 맞지 않는다(Codex 는 예시가 맞지 않는
/// 규칙 파일을 읽지 않는다). PM 명령 규칙은 `pm` 실행 파일 꼴이다.
#[test]
fn codex_rule_examples_match_their_patterns() {
    let rules = read(&["codex", ".codex", "rules", "default.rules"]);
    let mut checked = 0;
    for block in rules.split("prefix_rule(").skip(1) {
        let pattern = rule_cells(&bracket_list(block, "pattern"));
        for example in rule_examples(block, "match") {
            checked += 1;
            assert!(rule_matches(&pattern, &example), "match 예시가 pattern 과 맞지 않는다: {example:?} / {pattern:?}");
        }
        for example in rule_examples(block, "not_match") {
            assert!(!rule_matches(&pattern, &example), "not_match 예시가 pattern 과 맞는다: {example:?} / {pattern:?}");
        }
    }
    assert!(checked >= 10, "match 예시가 너무 적다: {checked}");
    assert!(rules.contains("\"pm\","), "PM 명령 규칙이 pm 실행 파일 꼴이 아니다");
}

/// 규칙 한 칸: 낱말 하나 또는 낱말 목록.
type RuleCell = Vec<String>;

/// `<이름> = [` 뒤에서 짝이 맞는 `]` 까지의 글(바깥 대괄호 제외).
fn bracket_list(block: &str, name: &str) -> String {
    let head = block.find(&format!("{name} = [")).unwrap_or_else(|| panic!("{name} 칸이 없다: {block}"));
    let body = &block[head + name.len() + 4..];
    let mut depth = 1;
    for (at, ch) in body.char_indices() {
        match ch {
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return body[..at].to_string();
                }
            }
            _ => {}
        }
    }
    panic!("{name} 칸의 대괄호가 닫히지 않는다: {block}");
}

/// pattern 목록을 칸으로 나눈다(`"낱말"` 또는 `["가", "나"]`).
fn rule_cells(list: &str) -> Vec<RuleCell> {
    let mut cells = Vec::new();
    let mut chars = list.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '[' => {
                let inner: String = chars.by_ref().take_while(|c| *c != ']').collect();
                cells.push(quoted_words(&inner));
            }
            '"' => {
                let word: String = chars.by_ref().take_while(|c| *c != '"').collect();
                cells.push(vec![word]);
            }
            _ => {}
        }
    }
    cells
}

fn quoted_words(text: &str) -> Vec<String> {
    text.split('"').enumerate().filter(|(index, _)| index % 2 == 1).map(|(_, word)| word.to_string()).collect()
}

/// `match`·`not_match` 예시 문자열(공백으로 나눈 argv). 그 칸이 없으면 빈 목록.
fn rule_examples(block: &str, name: &str) -> Vec<Vec<String>> {
    let Some(head) = block.find(&format!("\n    {name} = [")) else { return Vec::new() };
    quoted_words(&bracket_list(&block[head + 1..], name))
        .iter()
        .map(|example| example.split_whitespace().map(|word| word.trim_matches('\'').to_string()).collect())
        .collect()
}

/// 예시 argv 의 앞쪽 칸이 pattern 의 칸마다 낱말 하나(또는 목록 안의 한 낱말)와 같다.
fn rule_matches(pattern: &[RuleCell], argv: &[String]) -> bool {
    argv.len() >= pattern.len() && pattern.iter().zip(argv).all(|(cell, word)| cell.contains(word))
}

// ── OpenCode 출하 설정 (Python `test_opencode_permission_guard.py`, `test_opencode_ctx_guard.py` 의 설정 몫,
//    `test_opencode_adapter_v2_docs.py` 의 설정 몫) ─────────────────────────────────────────────────

/// 위험 명령 거부 패턴(claude 거부의 같은 명령).
const OPENCODE_DENY: [&str; 4] = ["rm *", "git push --force*", "git push -f*", "git clean -f*"];
/// opencode 는 되돌릴 수 있는 reset --hard 를 묻는다.
const OPENCODE_ASK: [&str; 1] = ["git reset --hard*"];
/// 실행 역할 카드(패턴맵 bash 가 프로젝트 설정과 같아야 하는 카드).
const OPENCODE_EXEC_CARDS: [&str; 4] = ["developer", "architect", "code-reviewer", "pm"];

fn opencode_project() -> JValue {
    loads(&strip_jsonc_trailing_commas(&mask_jsonc_comments(&read(&["opencode", ".opencode", "opencode.jsonc"])))).expect("opencode.jsonc 가 JSONC 로 읽힌다")
}

fn opencode_card(card: &str) -> pm_pycompat::pyyaml::Value {
    let text = read(&["opencode", ".opencode", "agents", &format!("{card}.md")]);
    let body = text.strip_prefix("---\n").unwrap_or_else(|| panic!("{card}: 머리말 없음"));
    let end = body.find("\n---\n").unwrap_or_else(|| panic!("{card}: 머리말 끝 없음"));
    pm_pycompat::pyyaml::safe_load(&body[..end]).unwrap_or_else(|error| panic!("{card}: {error}"))
}

/// YAML 패턴맵을 (패턴, 값) 쌍으로.
fn yaml_pairs(value: Option<&pm_pycompat::pyyaml::Value>) -> Vec<(String, String)> {
    match value {
        Some(pm_pycompat::pyyaml::Value::Map(entries)) => entries
            .iter()
            .map(|(key, value)| (key.as_str().unwrap().to_string(), value.as_str().unwrap().to_string()))
            .collect(),
        other => panic!("패턴맵 아님: {other:?}"),
    }
}

fn json_pairs(value: Option<&JValue>) -> Vec<(String, String)> {
    match value {
        Some(JValue::Obj(entries)) => entries.iter().map(|(key, value)| (key.clone(), value.as_str().unwrap().to_string())).collect(),
        other => panic!("패턴맵 아님: {other:?}"),
    }
}

fn value_of<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    pairs.iter().find(|(name, _)| name == key).map(|(_, value)| value.as_str())
}

/// 프로젝트 설정(`opencode.jsonc`)이 읽히고 bash 권한이 패턴맵이며, 기본 `*` 허용 위에 위험 명령은 거부, reset --hard 는 묻는다
/// (Python `test_project_config_exists_and_parses`, `test_project_config_denies_required_patterns`,
/// `test_project_config_asks_required_patterns`, `test_project_config_allows_wildcard_first`, `test_config_exists_and_parses`,
/// `test_config_keeps_existing_permission_guard`).
#[test]
fn opencode_project_config_guards_dangerous_bash() {
    let project = opencode_project();
    let bash = json_pairs(project.get("permission").and_then(|permission| permission.get("bash")));
    assert_eq!(value_of(&bash, "*"), Some("allow"), "{bash:?}");
    for pattern in OPENCODE_DENY {
        assert_eq!(value_of(&bash, pattern), Some("deny"), "{pattern}");
    }
    for pattern in OPENCODE_ASK {
        assert_eq!(value_of(&bash, pattern), Some("ask"), "{pattern}");
    }
}

/// 실행 역할 카드 넷의 bash 권한은 패턴맵이고 프로젝트 설정과 같다(위험 거부·reset 묻기 포함, Python
/// `test_agents_bash_permission_is_pattern_map_not_coarse`, `test_agents_deny_required_patterns`, `test_agents_ask_required_patterns`,
/// `test_agents_match_project_config`).
#[test]
fn opencode_exec_cards_bash_matches_the_project_config() {
    let project = json_pairs(opencode_project().get("permission").and_then(|permission| permission.get("bash")));
    for card in OPENCODE_EXEC_CARDS {
        let front = opencode_card(card);
        let bash = yaml_pairs(front.get("permission").and_then(|permission| permission.get("bash")));
        assert_eq!(bash, project, "{card}");
        for pattern in OPENCODE_DENY {
            assert_eq!(value_of(&bash, pattern), Some("deny"), "{card} {pattern}");
        }
        assert_eq!(value_of(&bash, OPENCODE_ASK[0]), Some("ask"), "{card}");
    }
}

/// PM 카드는 편집을 쓰고 위임은 네 역할만 허용한다. 다른 역할 카드는 다시 위임하지 않고 옛 `tools` 칸을 두지 않는다. researcher 는
/// 두 길(native·cross) 공용(`mode: all`)이고 읽기 도구·편집 허용, bash 는 위험 거부 패턴맵, task 거부다(Python
/// `test_pm_can_delegate_only_the_four_framework_roles`, `test_worker_agents_cannot_redelegate_and_use_permission_only`,
/// `test_opencode_adapter_v2_docs.py::test_opencode_researcher_writes_only_its_ticket_section`).
#[test]
fn opencode_cards_limit_delegation_and_researcher_tools() {
    use pm_pycompat::pyyaml::Value;
    let pm = opencode_card("pm");
    assert!(pm.get("tools").is_none());
    let permission = pm.get("permission").unwrap();
    assert_eq!(permission.get("edit").and_then(Value::as_str), Some("allow"));
    assert_eq!(
        yaml_pairs(permission.get("task")),
        [("*", "deny"), ("architect", "allow"), ("developer", "allow"), ("code-reviewer", "allow"), ("researcher", "allow")]
            .map(|(key, value)| (key.to_string(), value.to_string()))
    );
    for card in ["developer", "architect", "code-reviewer", "researcher"] {
        let front = opencode_card(card);
        assert!(front.get("tools").is_none(), "{card}");
        assert_eq!(front.get("permission").and_then(|p| p.get("task")).and_then(Value::as_str), Some("deny"), "{card}");
    }
    let researcher = opencode_card("researcher");
    assert_eq!(researcher.get("mode").and_then(Value::as_str), Some("all"));
    let permission = researcher.get("permission").unwrap();
    for tool in ["read", "glob", "grep", "list", "edit"] {
        assert_eq!(permission.get(tool).and_then(Value::as_str), Some("allow"), "{tool}");
    }
    assert_eq!(value_of(&yaml_pairs(permission.get("bash")), "rm *"), Some("deny"));
}

/// opencode 거부가 claude 출하 설정의 위험 거부 명령(rm, force push 둘, clean -f)을 같은 명령으로 따라간다(Python
/// `test_mirrors_claude_settings_deny`, `test_mirrors_claude_settings_local_deny` — 로컬 덮개는 추적 설정의 거부를 그대로 따른다).
#[test]
fn opencode_deny_mirrors_the_claude_settings_deny() {
    let claude = loads(&read(&["claude_code", ".claude", "settings.json"])).unwrap();
    let head = |pattern: &str| pattern.trim_end_matches('*').trim().to_string();
    let claude_heads: Vec<String> = strings(claude.get("permissions").and_then(|p| p.get("deny")))
        .iter()
        .filter_map(|rule| rule.strip_prefix("Bash(").and_then(|rest| rest.strip_suffix(')')))
        .map(head)
        .collect();
    let opencode_heads: Vec<String> = json_pairs(opencode_project().get("permission").and_then(|permission| permission.get("bash")))
        .into_iter()
        .filter(|(_, action)| action == "deny")
        .map(|(pattern, _)| head(&pattern))
        .collect();
    for risky in ["rm", "git push --force", "git push -f", "git clean -f"] {
        assert!(claude_heads.iter().any(|h| h == risky), "claude 거부에 {risky} 없음: {claude_heads:?}");
        assert!(opencode_heads.iter().any(|h| h == risky), "opencode 가 {risky} 를 따라가지 않음: {opencode_heads:?}");
    }
}

/// 출하 설정은 자동 압축을 끄지 않고, 적은 모델 한도마다 출력 상한이 창보다 작으며(계산 안내 주석 포함), opencode 고유 지침
/// (`pm-instructions.md`)을 instructions 에 싣는다(Python `test_config_does_not_disable_auto_compaction`,
/// `test_config_model_limits_keep_output_below_context`, `test_opencode_adapter_v2_docs.py::test_opencode_jsonc_registers_pm_instructions`).
#[test]
fn opencode_config_keeps_compaction_limits_and_instructions() {
    let project = opencode_project();
    match project.get("compaction").and_then(|compaction| compaction.get("auto")) {
        None | Some(JValue::Bool(true)) => {}
        other => panic!("compaction.auto 는 없거나 true 여야 한다: {other:?}"),
    }
    let mut checked = 0;
    if let Some(JValue::Obj(providers)) = project.get("provider") {
        for (provider, value) in providers {
            let Some(JValue::Obj(models)) = value.get("models") else { continue };
            for (model, entry) in models {
                let Some(limit) = entry.get("limit") else { continue };
                checked += 1;
                let (Some(JValue::Int(context)), Some(JValue::Int(output))) = (limit.get("context"), limit.get("output")) else {
                    panic!("{provider}/{model}: limit 값이 정수가 아니다");
                };
                assert!(output < context, "{provider}/{model}: output {output} >= context {context}");
            }
        }
    }
    assert!(checked > 0, "출하 모델에 limit 이 없다");
    let raw = read(&["opencode", ".opencode", "opencode.jsonc"]);
    assert!(raw.contains("limit.context − 출력 상한"), "limit 계산 안내 주석이 없다");
    assert!(strings(project.get("instructions")).iter().any(|item| item == ".opencode/pm-instructions.md"));
}
