//! 판단 원칙 레지스트리 해석·층 합치기·행동 직전 recall 판정 (Python `domain/principle_rules.py`·`app/principle_recall.py` 의
//! `judge_recall`).
//!
//! 레지스트리는 마크다운이다. `##`~`####` 머리가 묶음이고 `- ` 항목이 규칙이다. 항목이 `` `[<기준>: <정규식>]` `` 으로 시작하면 행동
//! 직전에 다시 띄울 recall 규칙, 아니면 판단 원칙이다. 꼬리표가 틀리거나 정규식이 컴파일되지 않는 항목은 버리지 않고 파손 수로
//! 센다. 정규식은 Rust `regex` 로 컴파일한다 — Python `re` 만 받는 꼴(뒤돌아보기, 역참조, `\Z`)은 파손이고 `$` 는 글 끝에서만
//! 맞는다(설계 다른 동작 11). 레지스트리 문법의 공백 `\s` 는 Python `str.isspace` 와 같게 `\x1c`~`\x1f` 를 더한다.

use pm_pycompat::pyfmt::{py_splitlines, py_strip};
use pm_pycompat::pyjson::{dumps, JValue, JsonLayout};
use regex::Regex;
use std::collections::BTreeSet;
use std::sync::OnceLock;

/// 주입 글의 글자 수 상한 — 넘으면 원문 대신 일치 수만 적는다.
pub const MAX_INJECT_CHARS: usize = 10_000;
/// 주입 글 줄의 앞머리.
pub const INJECT_PREFIX: &str = "[principle-recall]";

/// recall 기준(`[shell: …]` 등의 넷).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RecallOn {
    Shell,
    Edit,
    Delegate,
    Prompt,
}

impl RecallOn {
    pub const ALL: [RecallOn; 4] = [RecallOn::Shell, RecallOn::Edit, RecallOn::Delegate, RecallOn::Prompt];

    pub fn as_str(self) -> &'static str {
        match self {
            RecallOn::Shell => "shell",
            RecallOn::Edit => "edit",
            RecallOn::Delegate => "delegate",
            RecallOn::Prompt => "prompt",
        }
    }
}

impl std::str::FromStr for RecallOn {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        RecallOn::ALL.into_iter().find(|on| on.as_str() == text).ok_or(())
    }
}

/// 규칙이 온 층 — 출하 레지스트리(`pm_principles.md`)와 홈 로컬층(`pm_principles.local.md`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleLayer {
    Shipped,
    Local,
}

/// 레지스트리 항목 하나. `on` 이 없으면 판단 원칙(주입 대상 아님)이고 `source`·`matcher` 도 없다.
#[derive(Clone, Debug)]
pub struct Rule {
    pub bundle: String,
    pub on: Option<RecallOn>,
    /// 정규식 원문(키에 쓴다).
    pub source: Option<String>,
    pub matcher: Option<Regex>,
    pub text: String,
    pub layer: RuleLayer,
}

impl Rule {
    /// recall 키 `<기준>:<정규식>`(판단 원칙은 없음).
    pub fn key(&self) -> Option<String> {
        Some(format!("{}:{}", self.on?.as_str(), self.source.as_deref()?))
    }
}

/// 판정 결과(JSON 키 차례 `count, keys, text`, 파손이 있으면 `broken`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecallResult {
    pub count: usize,
    pub keys: Vec<String>,
    pub text: String,
    pub broken: Option<usize>,
}

/// Python `\s`(str 패턴)와 같은 공백 — Rust `\s` 에 `str.isspace` 만 받는 `\x1c`~`\x1f` 를 더한다.
macro_rules! py_space {
    () => {
        r"[\s\x1c-\x1f]"
    };
}

fn bundle_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(concat!("^#{2,4}", py_space!(), "+(.+?)", py_space!(), "*$")).expect("고정 정규식"))
}

fn item_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(concat!("^-", py_space!(), "+(.*)$")).expect("고정 정규식"))
}

fn tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(concat!(
            "^`\\[(?P<on>shell|edit|delegate|prompt):",
            py_space!(),
            "+(?P<match>.+?)\\]`",
            py_space!(),
            "+(?P<body>.+)$"
        ))
        .expect("고정 정규식")
    })
}

/// `_parse_text(text, layer=)` — (규칙들, 파손 항목 수). 줄은 Python `splitlines` 로 나눈다.
pub fn parse_registry(text: &str, layer: RuleLayer) -> (Vec<Rule>, usize) {
    let mut bundle = String::new();
    let mut rules = Vec::new();
    let mut broken = 0;
    for line in py_splitlines(text, false) {
        if let Some(heading) = bundle_re().captures(line) {
            bundle = heading[1].to_string();
            continue;
        }
        let Some(item) = item_re().captures(line) else { continue };
        let body = py_strip(&item[1]);
        if body.is_empty() {
            continue;
        }
        if !body.starts_with("`[") {
            rules.push(Rule { bundle: bundle.clone(), on: None, source: None, matcher: None, text: body.to_string(), layer });
            continue;
        }
        let Some(tag) = tag_re().captures(body) else {
            broken += 1;
            continue;
        };
        let source = tag["match"].to_string();
        let Ok(matcher) = Regex::new(&source) else {
            broken += 1;
            continue;
        };
        rules.push(Rule {
            bundle: bundle.clone(),
            on: tag["on"].parse().ok(),
            source: Some(source),
            matcher: Some(matcher),
            text: tag["body"].to_string(),
            layer,
        });
    }
    (rules, broken)
}

/// 합치기 키 — recall 은 (기준, 정규식), 판단 원칙은 글.
fn dedup_key(rule: &Rule) -> (Option<RecallOn>, String) {
    match (rule.on, &rule.source) {
        (Some(on), Some(source)) => (Some(on), source.clone()),
        _ => (None, rule.text.clone()),
    }
}

/// 출하층 뒤에 로컬층 — 같은 키면 뒤 것이 이기고 자리는 처음 나온 자리다(같은 층 안의 중복도 같다).
pub fn merge_layers(shipped: Vec<Rule>, local: Vec<Rule>) -> Vec<Rule> {
    let mut merged: Vec<((Option<RecallOn>, String), Rule)> = Vec::new();
    for rule in shipped.into_iter().chain(local) {
        let key = dedup_key(&rule);
        match merged.iter_mut().find(|(existing, _)| *existing == key) {
            Some((_, slot)) => *slot = rule,
            None => merged.push((key, rule)),
        }
    }
    merged.into_iter().map(|(_, rule)| rule).collect()
}

/// `judge_recall` — 이 기준에 맞는 아직 주입하지 않은 규칙의 수·키·글. 일치도 파손도 없으면 None.
pub fn judge_recall(rules: &[Rule], broken: usize, on: RecallOn, text: &str, seen: &BTreeSet<String>) -> Option<RecallResult> {
    let mut matched: Vec<(String, &str)> = Vec::new();
    for rule in rules.iter().filter(|rule| rule.on == Some(on)) {
        let (Some(key), Some(matcher)) = (rule.key(), &rule.matcher) else { continue };
        if seen.contains(&key) {
            continue;
        }
        if matcher.is_match(text) {
            matched.push((key, &rule.text));
        }
    }
    if matched.is_empty() && broken == 0 {
        return None;
    }
    let mut segments = Vec::new();
    if !matched.is_empty() {
        let body = matched.iter().map(|(_, text)| format!("- {text}")).collect::<Vec<_>>().join("\n");
        let mut rendered = format!("{INJECT_PREFIX} {body}");
        if rendered.chars().count() > MAX_INJECT_CHARS {
            rendered = format!("{INJECT_PREFIX} 매칭 {}건 — 문안 상한 초과로 값만 표시", matched.len());
        }
        segments.push(rendered);
    }
    if broken > 0 {
        segments.push(format!("{INJECT_PREFIX} 레지스트리 파손 항목 {broken}건 — 판정에서 제외"));
    }
    Some(RecallResult {
        count: matched.len(),
        keys: matched.into_iter().map(|(key, _)| key).collect(),
        text: segments.join("\n"),
        broken: (broken > 0).then_some(broken),
    })
}

/// 판정 결과의 JSON 한 줄(Python `json.dumps(result, ensure_ascii=False)`). None 은 `{"count": 0, "keys": [], "text": ""}`.
pub fn recall_json(result: Option<&RecallResult>) -> String {
    let empty = RecallResult { count: 0, keys: Vec::new(), text: String::new(), broken: None };
    let result = result.unwrap_or(&empty);
    let mut pairs = vec![
        ("count".to_string(), JValue::Int(result.count as i128)),
        ("keys".to_string(), JValue::Arr(result.keys.iter().map(|key| JValue::Str(key.clone())).collect())),
        ("text".to_string(), JValue::Str(result.text.clone())),
    ];
    if let Some(broken) = result.broken {
        pairs.push(("broken".to_string(), JValue::Int(broken as i128)));
    }
    dumps(&JValue::Obj(pairs), JsonLayout::OneLine)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn parse(text: &str) -> Vec<Rule> {
        let (rules, _) = parse_registry(text, RuleLayer::Shipped);
        merge_layers(rules, Vec::new())
    }

    fn judge(text: &str, on: RecallOn, input: &str) -> Option<RecallResult> {
        let (rules, broken) = parse_registry(text, RuleLayer::Shipped);
        judge_recall(&merge_layers(rules, Vec::new()), broken, on, input, &BTreeSet::new())
    }

    /// 공개 제품과 세 출하 템플릿의 레지스트리.
    fn shipped_registries() -> Vec<(String, String)> {
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
        let wiki = |base: PathBuf| base.join(".project_manager").join("wiki").join("pm_principles.md");
        let mut paths = vec![("product".to_string(), wiki(repo.clone()))];
        for target in ["claude_code", "codex", "opencode"] {
            paths.push((target.to_string(), wiki(repo.join("templates").join(target))));
        }
        paths.into_iter().map(|(name, path)| (name, std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())))).collect()
    }

    fn canonical() -> Vec<Rule> {
        parse(&shipped_registries()[0].1)
    }

    /// `test_tagged_item_parses_as_recall_with_on_and_match`.
    #[test]
    fn tagged_item_parses_as_recall_with_on_and_match() {
        let rules = parse("#### 번들\n- `[shell: git\\s+push]` 규칙 본문. 어기면 깨진다.\n");
        assert_eq!(rules.len(), 1);
        let rule = &rules[0];
        assert_eq!((rule.on, rule.source.as_deref(), rule.text.as_str(), rule.bundle.as_str()), (Some(RecallOn::Shell), Some("git\\s+push"), "규칙 본문. 어기면 깨진다.", "번들"));
        assert_eq!(rule.key().as_deref(), Some("shell:git\\s+push"));
    }

    /// `test_untagged_item_parses_as_judgment`.
    #[test]
    fn untagged_item_parses_as_judgment() {
        let rules = parse("#### 번들\n- 태그 없는 판단 원칙. 어기면 깨진다.\n");
        assert_eq!(rules.len(), 1);
        assert!(rules[0].on.is_none() && rules[0].source.is_none() && rules[0].matcher.is_none() && rules[0].key().is_none());
    }

    /// `test_broken_tag_is_excluded_and_not_silently_a_pass` (펼침 3).
    #[test]
    fn broken_tag_is_excluded_and_not_silently_a_pass() {
        for line in ["- `[unknown-on: x]` 잘못된 on 값.", "- `[shell x]` 콜론 없음.", "- `[shell: (unclosed]` 정규식 오류."] {
            let text = format!("#### 번들\n{line}\n");
            assert!(parse(&text).is_empty(), "{line}");
            let result = judge(&text, RecallOn::Shell, "git push").expect("파손은 결과로 드러난다");
            assert_eq!((result.count, result.broken), (0, Some(1)), "{line}");
        }
    }

    /// `test_blank_and_non_item_lines_are_ignored`.
    #[test]
    fn blank_and_non_item_lines_are_ignored() {
        let rules = parse("# 표제\n\n산문 한 줄(항목 아님).\n\n#### 번들\n- 유효한 판단 원칙. 어기면 깨진다.\n-   \n-\n");
        assert_eq!(rules.len(), 1);
    }

    /// `test_empty_registry_file_yields_zero_rules` 의 해석 몫.
    #[test]
    fn empty_registry_text_yields_zero_rules() {
        assert!(parse("").is_empty());
        assert_eq!(judge("", RecallOn::Shell, "git push"), None);
    }

    /// `test_crlf_line_endings_parse_the_same_as_lf`.
    #[test]
    fn crlf_line_endings_parse_the_same_as_lf() {
        let rules = parse("#### 번들\r\n- `[shell: git\\s+push]` 규칙 본문. 어기면 깨진다.\r\n");
        assert_eq!(rules.len(), 1);
        assert_eq!((rules[0].on, rules[0].text.as_str()), (Some(RecallOn::Shell), "규칙 본문. 어기면 깨진다."));
    }

    /// `test_duplicate_item_within_the_same_file_last_one_wins`.
    #[test]
    fn duplicate_item_within_the_same_file_last_one_wins() {
        let rules = parse("#### 번들\n- `[shell: git\\s+push]` 첫 번째 문구.\n- 사이 원칙.\n- `[shell: git\\s+push]` 두 번째 문구(이게 이긴다).\n");
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0].text, "두 번째 문구(이게 이긴다).", "자리는 처음 자리");
    }

    /// `test_judge_recall_text_at_exact_10000_char_cap_is_not_summarized`.
    #[test]
    fn judge_recall_text_at_exact_10000_char_cap_is_not_summarized() {
        let fixed = INJECT_PREFIX.chars().count() + 3;
        let body = "x".repeat(MAX_INJECT_CHARS - fixed);
        let result = judge(&format!("#### 번들\n- `[shell: git]` {body}\n"), RecallOn::Shell, "git").unwrap();
        assert_eq!(result.text.chars().count(), MAX_INJECT_CHARS);
        assert!(!result.text.contains("매칭"));
    }

    /// `test_judge_recall_text_at_10001_chars_is_summarized_not_truncated`.
    #[test]
    fn judge_recall_text_at_10001_chars_is_summarized_not_truncated() {
        let fixed = INJECT_PREFIX.chars().count() + 3;
        let body = "한".repeat(MAX_INJECT_CHARS - fixed + 1);
        let result = judge(&format!("#### 번들\n- `[shell: git]` {body}\n"), RecallOn::Shell, "git").unwrap();
        assert_eq!(result.text, "[principle-recall] 매칭 1건 — 문안 상한 초과로 값만 표시");
        assert_eq!(result.count, 1);
    }

    /// `test_local_layer_overrides_shipped_rule_with_same_match`.
    #[test]
    fn local_layer_overrides_shipped_rule_with_same_match() {
        let (shipped, _) = parse_registry("#### 공유\n- `[shell: git\\s+push]` 출하층 문구.\n", RuleLayer::Shipped);
        let (local, _) = parse_registry("#### 로컬\n- `[shell: git\\s+push]` 로컬층 문구.\n", RuleLayer::Local);
        let rules = merge_layers(shipped, local);
        assert_eq!(rules.len(), 1);
        assert_eq!((rules[0].text.as_str(), rules[0].layer), ("로컬층 문구.", RuleLayer::Local));
    }

    /// `test_local_layer_adds_distinct_rule_without_dropping_shipped`.
    #[test]
    fn local_layer_adds_distinct_rule_without_dropping_shipped() {
        let (shipped, _) = parse_registry("#### 공유\n- `[shell: git\\s+push]` 출하층 문구.\n", RuleLayer::Shipped);
        let (local, _) = parse_registry("#### 로컬\n- 로컬 전용 판단 원칙.\n", RuleLayer::Local);
        let texts: Vec<String> = merge_layers(shipped, local).into_iter().map(|rule| rule.text).collect();
        assert_eq!(texts, ["출하층 문구.", "로컬 전용 판단 원칙."]);
    }

    /// `test_judge_recall_never_raises_on_hostile_input` (펼침 3).
    #[test]
    fn judge_recall_never_raises_on_hostile_input() {
        let registry = "#### 공유\n- `[shell: git]` 문구. 어기면 깨진다.\n";
        for input in [String::new(), "\u{0}\u{1}binary-ish\u{ff}".to_string(), "x".repeat(100_000)] {
            assert_eq!(judge(registry, RecallOn::Shell, &input), None);
        }
    }

    /// `test_judge_recall_dedups_against_seen`.
    #[test]
    fn judge_recall_dedups_against_seen() {
        let (rules, broken) = parse_registry("#### 공유\n- `[shell: git\\s+push]` 문구. 어기면 깨진다.\n", RuleLayer::Shipped);
        let first = judge_recall(&rules, broken, RecallOn::Shell, "git push", &BTreeSet::new()).unwrap();
        assert_eq!(first.count, 1);
        let seen: BTreeSet<String> = first.keys.into_iter().collect();
        assert_eq!(judge_recall(&rules, broken, RecallOn::Shell, "git push", &seen), None);
    }

    /// `test_judge_recall_caps_rendered_text_and_reports_match_count` 바꿔 옮김 — 상수를 바꿔 끼우는 대신 긴 원칙 둘로 상한을 넘긴다.
    #[test]
    fn judge_recall_caps_rendered_text_and_reports_match_count() {
        let long = "긴 규칙 본문".repeat(2_000);
        let registry = format!("#### 공유\n- `[shell: git]` {long}\n- `[shell: push]` 둘째.\n");
        let result = judge(&registry, RecallOn::Shell, "git push").unwrap();
        assert_eq!(result.count, 2);
        assert_eq!(result.keys, ["shell:git", "shell:push"]);
        assert_eq!(result.text, "[principle-recall] 매칭 2건 — 문안 상한 초과로 값만 표시");
    }

    /// `test_broken_registry_pattern_is_undecidable_not_a_pass`.
    #[test]
    fn broken_registry_pattern_is_undecidable_not_a_pass() {
        let result = judge("#### 공유\n- `[shell: (unclosed]` 파손 항목.\n- `[shell: git\\s+push]` 정상 항목. 어기면 깨진다.\n", RecallOn::Shell, "git push").unwrap();
        assert_eq!((result.count, result.broken), (1, Some(1)));
        assert_eq!(result.text, "[principle-recall] - 정상 항목. 어기면 깨진다.\n[principle-recall] 레지스트리 파손 항목 1건 — 판정에서 제외");
    }

    /// `test_broken_registry_warning_is_carried_in_the_single_text_field_all_adapters_inject`.
    #[test]
    fn broken_registry_warning_is_carried_in_the_single_text_field() {
        let result = judge("#### 공유\n- `[shell: (unclosed]` 파손 항목.\n", RecallOn::Shell, "아무 텍스트나").unwrap();
        assert_eq!((result.count, result.broken), (0, Some(1)));
        assert_eq!(result.text, "[principle-recall] 레지스트리 파손 항목 1건 — 판정에서 제외");
    }

    /// `test_canonical_registry_recall_and_judgment_counts`·`test_canonical_registry_loads_from_each_shipped_target` 합침(T2) —
    /// Rust regex 로 네 레지스트리 모두 recall 15·판단 13·파손 0.
    #[test]
    fn canonical_registries_load_with_rust_regex() {
        for (name, text) in shipped_registries() {
            let (rules, broken) = parse_registry(&text, RuleLayer::Shipped);
            let rules = merge_layers(rules, Vec::new());
            let recall = rules.iter().filter(|rule| rule.on.is_some()).count();
            assert_eq!((rules.len(), recall, broken), (28, 15, 0), "{name}");
        }
    }

    /// `test_canonical_registry_recall_matches_have_no_private_reference`.
    #[test]
    fn canonical_registry_recall_matches_have_no_private_reference() {
        let forbidden = Regex::new(r"T-\d{4}|PM\s*\d+차|20\d\d-\d\d-\d\d").unwrap();
        let offenders: Vec<String> = canonical().into_iter().filter(|rule| forbidden.is_match(&rule.text)).map(|rule| rule.text).collect();
        assert!(offenders.is_empty(), "{offenders:?}");
    }

    /// `test_canonical_delegate_rule_requires_contracts_for_every_finding`·`test_delegator_grants_equal_authority_is_registered`
    /// 합침(문구 검사 목록 하나, T4) — 회상 확인을 포함한다.
    #[test]
    fn canonical_rule_texts_and_recall() {
        let rules = canonical();
        let delegate = rules.iter().find(|rule| rule.key().as_deref() == Some("delegate:architect|developer|code-reviewer")).unwrap();
        for needle in ["severity와 무관하게 모든 finding마다", "완전성·실행 가능성을 포함해 읽기로 판정 가능한 차단 사유를"] {
            assert!(delegate.text.contains(needle), "{needle}");
        }
        assert!(!delegate.text.contains("reviewer는 must-fix마다"));
        let equal: Vec<&Rule> = rules.iter().filter(|rule| rule.text.contains("위임자는 피위임자에게 자신과 같은 권한을 준다")).collect();
        assert_eq!(equal.len(), 1);
        assert!(equal[0].text.contains("위임 방향·하네스 조합 무관") && equal[0].on == Some(RecallOn::Edit));
        for probe in ["delegate 경로를 고친다", "위임 경로를 고친다", "codex argv"] {
            let recalled = judge_recall(&rules, 0, RecallOn::Edit, probe, &BTreeSet::new()).expect(probe);
            assert!(recalled.text.contains("같은 권한을 준다"), "{probe}");
        }
    }

    /// 결과 JSON — 키 차례, 파손 칸은 있을 때만, None 꼴, 한글 그대로.
    #[test]
    fn recall_json_key_order_and_none_shape() {
        assert_eq!(recall_json(None), r#"{"count": 0, "keys": [], "text": ""}"#);
        let result = RecallResult { count: 1, keys: vec!["edit:(^|/)tests?/".into()], text: "[principle-recall] - 한".into(), broken: Some(2) };
        assert_eq!(recall_json(Some(&result)), r#"{"count": 1, "keys": ["edit:(^|/)tests?/"], "text": "[principle-recall] - 한", "broken": 2}"#);
    }

    /// 다른 동작 11 — Python `re` 만 받는 꼴(뒤돌아보기·역참조·`\Z`)은 Rust 에서 파손이다. 이 여섯 줄은 Python 파손 3, Rust 파손 6.
    #[test]
    fn python_only_regex_syntax_is_broken_in_rust() {
        let local = "- `[shell: (?<=git )push]` 뒤돌아보기.\n- `[shell: (a)\\1]` 역참조.\n- `[shell: push\\Z]` 끝.\n- `[shell: (unclosed]` x.\n- `[weird: x]` y.\n- `[shell:x]` z.\n";
        let (rules, broken) = parse_registry(local, RuleLayer::Local);
        assert_eq!((rules.len(), broken), (0, 6));
        assert_eq!(judge_recall(&rules, broken, RecallOn::Shell, "git push", &BTreeSet::new()).unwrap().count, 0);
    }

    /// 다른 동작 11 — `$` 는 글 끝에서만 맞는다(Python 은 끝 줄바꿈 앞에서도 맞는다). 출하 규칙 `\.py$` 의 경우.
    #[test]
    fn dollar_matches_only_at_text_end() {
        let rules = canonical();
        let py_rule: Vec<&Rule> = rules.iter().filter(|rule| rule.source.as_deref() == Some("\\.py$")).collect();
        assert_eq!(py_rule.len(), 1);
        let matcher = py_rule[0].matcher.as_ref().unwrap();
        assert!(matcher.is_match("tools/a.py"));
        assert!(!matcher.is_match("tools/a.py\n"), "Python 은 맞고 Rust 는 맞지 않는다");
    }

    /// 같은 기준의 recall 규칙만 보고 판단 원칙은 주입하지 않는다.
    #[test]
    fn judge_sees_only_rules_of_the_same_on() {
        let registry = "#### 공유\n- 판단 원칙 git.\n- `[edit: git]` 편집.\n- `[shell: git]` 셸.\n";
        let result = judge(registry, RecallOn::Shell, "git").unwrap();
        assert_eq!((result.keys.clone(), result.text.as_str()), (vec!["shell:git".to_string()], "[principle-recall] - 셸."));
        assert_eq!(judge(registry, RecallOn::Prompt, "git"), None);
    }

    /// 출하 recall 정규식 15개 — Python `re` 와 뜻이 갈리는 꼴(뒤돌아보기, 역참조, `\Z`, 이름 붙은 역참조)이 없고, `$` 를 쓰는 것은
    /// 편집 경로 규칙 셋뿐이다(편집 경로 글에는 끝 줄바꿈이 없다).
    #[test]
    fn shipped_recall_patterns_avoid_python_only_syntax() {
        let sources: Vec<String> = canonical().into_iter().filter_map(|rule| rule.source).collect();
        assert_eq!(sources.len(), 15);
        for source in &sources {
            for python_only in ["(?<", "(?P=", "\\Z", "\\1", "(?#"] {
                assert!(!source.contains(python_only), "{source}");
            }
        }
        let dollar: Vec<&String> = sources.iter().filter(|source| source.contains('$')).collect();
        assert_eq!(dollar.len(), 3, "{dollar:?}");
    }

    /// 묶음 머리는 `##`~`####` 만, 꼬리표 공백은 Python `isspace`(`\x1f` 포함)와 같다.
    #[test]
    fn bundle_heading_levels_and_python_space() {
        let rules = parse("## 둘  \n- a.\n##### 다섯\n- b.\n#셋\n- c.\n");
        let bundles: Vec<&str> = rules.iter().map(|rule| rule.bundle.as_str()).collect();
        assert_eq!(bundles, ["둘", "둘", "둘"]);
        let tagged = parse("#### x\n- `[shell:\u{1f}git]`\u{1f}본문\n-\u{1f}판단.\n");
        assert_eq!(tagged.len(), 2);
        assert_eq!((tagged[0].on, tagged[0].text.as_str(), tagged[1].text.as_str()), (Some(RecallOn::Shell), "본문", "판단."));
        assert_eq!("prompt".parse::<RecallOn>(), Ok(RecallOn::Prompt));
        assert!("read".parse::<RecallOn>().is_err());
    }
}
