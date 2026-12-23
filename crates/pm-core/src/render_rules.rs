//! 출하 파일 그리기 규칙 (Python `domain/render_rules.py` 전부, `app/adapter_render.py`, `app/update_render.py` 의 순수 부분,
//! `app/render_lint.py` 의 `_RENDER_TOKEN_RE`): 스킬 호출 표기, 운영 토큰 채우기, 미사용 프로필과 모델 줄 중화, 남은 토큰 검사,
//! 카드 추론 값 확인, local.conf 값에서 운영 값 얻기, 평탄 명령·codex 상세 고쳐 쓰기, 그리기 갈래.
//!
//! 카드 추론 값의 허용집합 조회(하네스 계약)는 부르는 쪽이 함수로 넘긴다(`render_adapter` 의 `reasoning_allowed`). opencode 는
//! 모델 목록 조회가 필요해 `pm_infra::render` 가 붙인다.
//!
//! Python 정규식 넷은 앞뒤 둘러보기와 뒤 참조를 써서 regex crate 로 옮길 수 없다. 같은 판정을 손으로 한다: 글을 왼쪽부터
//! 보며 시작 글자 자리마다 앞 조건을 보고, 스킬 이름을 길이 내림 순서(같은 길이는 입력 순서)로 대 보아 뒤 조건까지 맞는
//! 첫 이름을 고른다(Python 의 되짚기가 같은 자리에서 다음 이름을 시도하는 것과 같다). 인자 꼴 `[ \t][^`\n]*` 다음 닫는
//! 백틱은 인자 안에 백틱이 없어 되짚기 갈래가 없다. 한 글자 `\w` 판정은 regex crate 의 `\w` 다(공통 규칙).

use crate::conf_schema::OPERATIONAL_CONF_KEYS;
use crate::exit::EngineError;
use crate::manifest_rules::ManifestEntry;
use crate::markdown_text::normalized_newlines;
use pm_pycompat::pyfmt::{py_lstrip, py_repr_str, py_splitlines};
use regex::Regex;
use std::collections::BTreeSet;
use std::fmt;
use std::sync::OnceLock;

/// 스킬 호출 표기 — 키는 `templates/` 아래 실제 폴더 이름.
pub const SKILL_ENTRY_PREFIX_BY_TEMPLATE_DIR: [(&str, &str); 4] = [("claude_code", "/"), ("codex", "$"), ("opencode", "/"), ("agy", "/")];
/// 병기 라벨.
pub const HARNESS_LABEL_BY_TEMPLATE_DIR: [(&str, &str); 4] = [("claude_code", "claude"), ("codex", "codex"), ("opencode", "opencode"), ("agy", "agy")];
/// 병기 라벨 자리에 올 수 있는 이름(`(?:claude|codex|opencode|agy)`).
const LABEL_WORDS: [&str; 4] = ["claude", "codex", "opencode", "agy"];
const LABEL_JOINER: &str = "·";
const GROUP_JOINER: &str = " / ";

/// 렌더가 자족 산출물 또는 카드 값 조건을 어겼다(남은 토큰·옛 omit 표시, 미등록 템플릿 표기, 추론 값).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderLeakError(pub String);

impl RenderLeakError {
    pub const TYPE_NAME: &'static str = "RenderLeakError";
}

impl fmt::Display for RenderLeakError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn token_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\{\{[A-Z_]+\}\}").expect("고정 정규식"))
}

fn word_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A\w\z").expect("고정 정규식"))
}

/// `sorted(set(_RENDER_TOKEN_RE.findall(text)))`.
pub fn render_tokens(text: &str) -> Vec<String> {
    token_re().find_iter(text).map(|m| m.as_str().to_string()).collect::<BTreeSet<_>>().into_iter().collect()
}

fn is_word(c: char) -> bool {
    let mut buf = [0u8; 4];
    word_re().is_match(c.encode_utf8(&mut buf))
}

/// `[A-Za-z0-9_.>/\-]`.
fn is_path_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '>' | '/' | '-')
}

fn char_before(text: &str, pos: usize) -> Option<char> {
    text[..pos].chars().next_back()
}

fn char_at(text: &str, pos: usize) -> Option<char> {
    text[pos..].chars().next()
}

/// 맞은 자리 — `[start, end)` 와 스킬 이름·인자.
struct Hit {
    start: usize,
    end: usize,
    skill: String,
    args: String,
}

/// `(?P<args>(?:[ \t][^`\n]*)?)` 다음 닫는 백틱 — 닫는 백틱 뒤 자리와 인자.
fn args_then_backtick(text: &str, pos: usize) -> Option<(usize, String)> {
    let rest = &text[pos..];
    let args_len = match rest.chars().next() {
        Some(' ' | '\t') => rest.find(['`', '\n']).unwrap_or(rest.len()),
        _ => 0,
    };
    (rest[args_len..].starts_with('`')).then(|| (pos + args_len + 1, rest[..args_len].to_string()))
}

/// `\((?:claude|codex|opencode|agy)(?:·(?:claude|codex|opencode|agy))*\)` — 맞으면 끝 자리.
fn label_group(text: &str, pos: usize) -> Option<usize> {
    let mut at = pos + text[pos..].strip_prefix('(').map(|_| 1)?;
    let label = |at: usize| LABEL_WORDS.iter().find(|word| text[at..].starts_with(*word)).map(|word| at + word.len());
    at = label(at)?;
    while let Some(next) = text[at..].strip_prefix(LABEL_JOINER).and_then(|_| label(at + LABEL_JOINER.len())) {
        at = next;
    }
    text[at..].starts_with(')').then_some(at + 1)
}

/// 이 자리에서 이름 목록 순서대로 `attempt` 가 받아 주는 첫 이름.
fn first_name<'n>(text: &str, pos: usize, names: &'n [String], mut attempt: impl FnMut(&'n str, usize) -> Option<(usize, String)>) -> Option<(&'n str, usize, String)> {
    names.iter().filter(|name| text[pos..].starts_with(name.as_str())).find_map(|name| {
        attempt(name, pos + name.len()).map(|(end, args)| (name.as_str(), end, args))
    })
}

/// 정규식 넷의 갈래.
#[derive(Clone, Copy)]
enum Pattern {
    /// `` `/<스킬> 인자` `` — 앞 `[A-Za-z0-9_.>/\-]` 아님, 뒤 병기 라벨 아님.
    CanonicalInline,
    /// `/<스킬>` — 앞 `[\w.>/=\-`]` 아님·`](` 아님, 뒤 `[\w>/\-]` 와 `.[A-Za-z0-9_]` 아님.
    CanonicalPlain,
    /// `$<스킬>` — 앞뒤 `[A-Za-z0-9_.>/\-]` 아님, 같은 줄 뒤에 병기 라벨 붙은 코드 스팬 아님.
    ConcreteCodex,
    /// 병기된 묶음 `` `/<스킬> 인자`(라벨) / `$<스킬> 인자`(라벨) … ``.
    AnnotatedGroup,
}

fn hit_at(pattern: Pattern, text: &str, start: usize, names: &[String]) -> Option<Hit> {
    let rest = &text[start..];
    let before = char_before(text, start);
    let found = match pattern {
        Pattern::CanonicalInline => {
            if !rest.starts_with("`/") || before.is_some_and(is_path_char) {
                return None;
            }
            first_name(text, start + 2, names, |_, at| {
                let (end, args) = args_then_backtick(text, at)?;
                label_group(text, end).is_none().then_some((end, args))
            })
        }
        Pattern::CanonicalPlain => {
            if !rest.starts_with('/') || before.is_some_and(|c| is_word(c) || matches!(c, '.' | '>' | '/' | '=' | '-' | '`')) {
                return None;
            }
            if text[..start].ends_with("](") {
                return None;
            }
            first_name(text, start + 1, names, |_, at| {
                let blocked = match char_at(text, at) {
                    Some(c) if is_word(c) || matches!(c, '>' | '/' | '-') => true,
                    Some('.') => char_at(text, at + 1).is_some_and(|c| c.is_ascii_alphanumeric() || c == '_'),
                    _ => false,
                };
                (!blocked).then(|| (at, String::new()))
            })
        }
        Pattern::ConcreteCodex => {
            if !rest.starts_with('$') || before.is_some_and(is_path_char) {
                return None;
            }
            first_name(text, start + 1, names, |_, at| {
                if char_at(text, at).is_some_and(is_path_char) {
                    return None;
                }
                let tail = &text[at..];
                let annotated = match tail.find(['`', '\n']) {
                    Some(stop) if tail[stop..].starts_with('`') => label_group(text, at + stop + 1).is_some(),
                    _ => false,
                };
                (!annotated).then(|| (at, String::new()))
            })
        }
        Pattern::AnnotatedGroup => {
            if !(rest.starts_with("`/") || rest.starts_with("`$")) {
                return None;
            }
            first_name(text, start + 2, names, |skill, at| {
                let (closed, args) = args_then_backtick(text, at)?;
                let mut end = label_group(text, closed)?;
                let mut repeats = 0;
                loop {
                    let tail = &text[end..];
                    let Some(next) = tail.strip_prefix(" / `").filter(|t| t.starts_with('/') || t.starts_with('$')) else { break };
                    let body = &next[1..];
                    let repeated = format!("{skill}{args}`");
                    if !body.starts_with(&repeated) {
                        break;
                    }
                    let Some(after) = label_group(text, end + GROUP_JOINER.len() + 2 + repeated.len()) else { break };
                    end = after;
                    repeats += 1;
                }
                (repeats > 0).then_some((end, args))
            })
        }
    };
    found.map(|(skill, end, args)| Hit { start, end, skill: skill.to_string(), args })
}

/// `pattern.search(text)` 가 맞는가.
fn search(pattern: Pattern, text: &str, names: &[String]) -> bool {
    text.char_indices().any(|(start, _)| hit_at(pattern, text, start, names).is_some())
}

/// `pattern.sub(replace, text)` — 왼쪽부터 겹치지 않게.
fn sub(pattern: Pattern, text: &str, names: &[String], replace: impl Fn(&Hit) -> String) -> String {
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut pos = 0;
    while pos < text.len() {
        match hit_at(pattern, text, pos, names) {
            Some(hit) => {
                out.push_str(&text[copied..hit.start]);
                out.push_str(&replace(&hit));
                copied = hit.end;
                pos = hit.end;
            }
            None => pos += char_at(text, pos).map_or(1, char::len_utf8),
        }
    }
    out.push_str(&text[copied..]);
    out
}

fn table_get(table: &[(&'static str, &'static str)], key: &str) -> Option<&'static str> {
    table.iter().find(|(name, _)| *name == key).map(|(_, value)| *value)
}

/// `render_skill_entry_notation(text, template_dir, skill_names=…, source=…)` — canonical `/<스킬>` 호출 표기를 고른 템플릿
/// 하네스의 표기로 바꾼다. 표기가 다른 하네스가 함께면 병기한다. 토큰이 있는데 템플릿 값이 미등록이면 `RenderLeakError`.
pub fn render_skill_entry_notation(
    text: &str,
    template_dirs: &[&str],
    source: Option<&str>,
    skill_names: &[String],
) -> Result<String, RenderLeakError> {
    if skill_names.is_empty() {
        return Ok(text.to_string());
    }
    let mut names: Vec<String> = skill_names.to_vec();
    names.sort_by_key(|name| std::cmp::Reverse(name.chars().count()));
    let mut dirs: Vec<&str> = Vec::new();
    for dir in template_dirs {
        if !dirs.contains(dir) {
            dirs.push(dir);
        }
    }
    let mut text = text.to_string();
    if dirs.len() > 1 {
        text = sub(Pattern::AnnotatedGroup, &text, &names, |hit| format!("`/{}{}`", hit.skill, hit.args));
    }
    let has_canonical = search(Pattern::CanonicalInline, &text, &names) || search(Pattern::CanonicalPlain, &text, &names);
    let has_multi_codex_source = dirs.len() > 1 && search(Pattern::ConcreteCodex, &text, &names);
    if !has_canonical && !has_multi_codex_source {
        return Ok(text);
    }
    let unknown: Vec<&str> = dirs
        .iter()
        .copied()
        .filter(|dir| table_get(&SKILL_ENTRY_PREFIX_BY_TEMPLATE_DIR, dir).is_none() || table_get(&HARNESS_LABEL_BY_TEMPLATE_DIR, dir).is_none())
        .collect();
    if dirs.is_empty() || !unknown.is_empty() {
        let place = source.map(|source| format!(" ({source})")).unwrap_or_default();
        let shown = if unknown.is_empty() { "(empty)".to_string() } else { unknown.join(", ") };
        return Err(RenderLeakError(format!(
            "스킬 호출 표기 렌더{place} 실패 — templates/{shown} 표기 값이 미등록이다. 새 하네스의 실제 호출 표기를 registry에 명시하라."
        )));
    }
    let mut by_prefix: Vec<(&str, Vec<&str>)> = Vec::new();
    for dir in &dirs {
        let prefix = table_get(&SKILL_ENTRY_PREFIX_BY_TEMPLATE_DIR, dir).expect("위에서 확인함");
        let label = table_get(&HARNESS_LABEL_BY_TEMPLATE_DIR, dir).expect("위에서 확인함");
        match by_prefix.iter_mut().find(|(known, _)| *known == prefix) {
            Some((_, labels)) => labels.push(label),
            None => by_prefix.push((prefix, vec![label])),
        }
    }
    if by_prefix.len() > 1 {
        text = sub(Pattern::ConcreteCodex, &text, &names, |hit| format!("/{}", hit.skill));
    }
    let annotated = |skill: &str, args: &str| {
        by_prefix
            .iter()
            .map(|(prefix, labels)| format!("`{prefix}{skill}{args}`({})", labels.join(LABEL_JOINER)))
            .collect::<Vec<_>>()
            .join(GROUP_JOINER)
    };
    let inline = sub(Pattern::CanonicalInline, &text, &names, |hit| match by_prefix.as_slice() {
        [(prefix, _)] => format!("`{prefix}{}{}`", hit.skill, hit.args),
        _ => annotated(&hit.skill, &hit.args),
    });
    Ok(sub(Pattern::CanonicalPlain, &inline, &names, |hit| match by_prefix.as_slice() {
        [(prefix, _)] => format!("{prefix}{}", hit.skill),
        _ => annotated(&hit.skill, ""),
    }))
}

// ── 운영 토큰·위임 토큰 표 ──

/// 위임 토큰 → local.conf 키(`DELEGATE_MODEL_CONF_KEYS`, 선언 차례). 위임 토큰의 단일 표다.
pub const DELEGATE_MODEL_CONF_KEYS: [(&str, &str); 10] = [
    ("DELEGATE_MODEL_DEVELOPER", "delegate.developer.model"),
    ("DELEGATE_REASONING_DEVELOPER", "delegate.developer.reasoning"),
    ("DELEGATE_MODEL_DEVELOPER_HARD", "delegate.developer.hard.model"),
    ("DELEGATE_REASONING_DEVELOPER_HARD", "delegate.developer.hard.reasoning"),
    ("DELEGATE_MODEL_RESEARCHER", "delegate.researcher.model"),
    ("DELEGATE_REASONING_RESEARCHER", "delegate.researcher.reasoning"),
    ("DELEGATE_MODEL_ARCHITECT", "delegate.architect.model"),
    ("DELEGATE_REASONING_ARCHITECT", "delegate.architect.reasoning"),
    ("DELEGATE_MODEL_CODE_REVIEWER", "delegate.code-reviewer.model"),
    ("DELEGATE_REASONING_CODE_REVIEWER", "delegate.code-reviewer.reasoning"),
];

/// 어댑터 폴더 → (토큰 접두 → 그 값을 싣는 카드 필드). 카드 형식이 필드 이름을 정한다(`CARD_FIELD_TOKEN_PREFIXES`).
pub const CARD_FIELD_TOKEN_PREFIXES: [(&str, [(&str, &str); 2]); 3] = [
    (".claude", [("DELEGATE_MODEL_", "model"), ("DELEGATE_REASONING_", "effort")]),
    (".codex", [("DELEGATE_MODEL_", "model"), ("DELEGATE_REASONING_", "model_reasoning_effort")]),
    (".opencode", [("DELEGATE_MODEL_", "model"), ("DELEGATE_REASONING_", "variant")]),
];

/// 어댑터 폴더 → 하네스(`CARD_HARNESS_BY_ADAPTER_DIR`). 카드가 어느 하네스 프로필인가의 단일 판정원이다.
pub const CARD_HARNESS_BY_ADAPTER_DIR: [(&str, &str); 3] = [(".claude", "claude"), (".codex", "codex"), (".opencode", "opencode")];

/// 운영 토큰 가운데 위임 표 밖의 고정 넷(`OPERATIONAL_KEYS` 앞부분).
const FIXED_OPERATIONAL_KEYS: [&str; 4] = ["PROJECT_NAME", "PROJECT_TAGLINE", "DATE", "OPENCODE_PRO_MODEL"];
/// opencode 모델 토큰의 키와 토큰(`_OPENCODE_MODEL_KEY`, `OPENCODE_MODEL_TOKEN`).
const OPENCODE_MODEL_KEY: &str = "OPENCODE_PRO_MODEL";
const OPENCODE_MODEL_TOKEN: &str = "{{OPENCODE_PRO_MODEL}}";
/// 중화한 줄에 남기는 형식 힌트.
const MODEL_TODO_PLACEHOLDER: &str = "<provider/model>";
const DELEGATE_MODEL_TODO_PLACEHOLDER: &str = "<model>";
const DELEGATE_REASONING_TODO_PLACEHOLDER: &str = "<reasoning>";
/// 추론 토큰 접두.
const DELEGATE_REASONING_TOKEN_PREFIX: &str = "DELEGATE_REASONING_";
/// 프로필 키의 하네스·모델 칸 이름.
const HARNESS_CONF_SUFFIX: &str = ".harness";
const MODEL_CONF_SUFFIX: &str = ".model";
const REASONING_CONF_SUFFIX: &str = ".reasoning";

/// `OPERATIONAL_KEYS` — 고정 넷과 위임 토큰 열(위임 표에서 얻는다).
pub fn operational_keys() -> Vec<&'static str> {
    FIXED_OPERATIONAL_KEYS.into_iter().chain(DELEGATE_MODEL_CONF_KEYS.map(|(token, _)| token)).collect()
}

fn table_lookup<'t>(table: &'t [(&'static str, &'static str)], key: &str) -> Option<&'static str> {
    table.iter().find(|(name, _)| *name == key).map(|(_, value)| *value)
}

fn pair_lookup<'p>(pairs: &'p [(String, String)], key: &str) -> Option<&'p str> {
    pairs.iter().find(|(name, _)| name == key).map(|(_, value)| value.as_str())
}

/// `_harness_conf_key(conf_key)` — 같은 프로필의 `.harness` 키.
fn harness_conf_key(conf_key: &str) -> String {
    format!("{}{HARNESS_CONF_SUFFIX}", conf_key.rsplit_once('.').map_or(conf_key, |(head, _)| head))
}

/// `DELEGATE_HARNESS_CONF_KEYS` — 위임 토큰 → 그 프로필의 하네스 키(위임 표 차례).
pub fn delegate_harness_conf_keys() -> Vec<(&'static str, String)> {
    DELEGATE_MODEL_CONF_KEYS.iter().map(|(token, conf_key)| (*token, harness_conf_key(conf_key))).collect()
}

/// 카드 필드 이름(`_CARD_FIELD_NAMES`) — 긴 이름 먼저, 같으면 이름 차례.
fn card_field_names() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = Vec::new();
    for (_, fields) in CARD_FIELD_TOKEN_PREFIXES {
        for (_, field) in fields {
            if !names.contains(&field) {
                names.push(field);
            }
        }
    }
    names.sort_by(|a, b| b.len().cmp(&a.len()).then(a.cmp(b)));
    names
}

/// `_MODEL_FIELD_LINE_RE` — 카드 필드 줄(`<필드>\s*[:=]` 로 시작).
fn model_field_line_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        let alternation = card_field_names().iter().map(|name| regex::escape(name)).collect::<Vec<_>>().join("|");
        Regex::new(&format!(r"\A(?:{alternation})\s*[:=]")).expect("고정 정규식")
    })
}

/// `_ANY_TOKEN_RE` 의 이름 칸.
fn token_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\{\{([A-Z_]+)\}\}").expect("고정 정규식"))
}

/// `_STRAY_MARKER_RE` — 옛 자유서술 omit 표시.
fn stray_marker_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<!--\s*/?pm:omit-if-empty\b[^>]*-->").expect("고정 정규식"))
}

/// 글 안의 `{{[A-Z_]+}}` 이름들(정렬, 겹침 없음).
pub fn token_names(text: &str) -> Vec<String> {
    token_name_re().captures_iter(text).map(|caps| caps[1].to_string()).collect::<BTreeSet<_>>().into_iter().collect()
}

// ── 카드 하네스와 미사용 프로필 ──

/// `_card_adapter_dir(card_path)` — 인스턴스 기준 카드 경로의 첫 마디가 어댑터 폴더면 그 폴더.
pub fn card_adapter_dir(card_path: Option<&str>) -> Option<&'static str> {
    let rel = card_path?.replace('\\', "/");
    let rel = rel.trim_start_matches('/');
    if rel.is_empty() {
        return None;
    }
    let first = rel.split('/').next().unwrap_or(rel);
    CARD_HARNESS_BY_ADAPTER_DIR.iter().find(|(dir, _)| *dir == first).map(|(dir, _)| *dir)
}

/// `card_harness_from_path(card_path)` — 카드가 속한 하네스(판정할 수 없으면 None).
pub fn card_harness_from_path(card_path: Option<&str>) -> Option<&'static str> {
    card_adapter_dir(card_path).and_then(|dir| table_lookup(&CARD_HARNESS_BY_ADAPTER_DIR, dir))
}

/// `unused_delegate_profiles(card_path, delegate_harness)` — 카드 하네스와 conf 하네스가 다른 위임 토큰 → conf 하네스.
pub fn unused_delegate_profiles(card_path: Option<&str>, delegate_harness: &[(String, String)]) -> Vec<(String, String)> {
    let Some(card_harness) = card_harness_from_path(card_path) else {
        return Vec::new();
    };
    delegate_harness
        .iter()
        .filter(|(token, harness)| {
            !harness.is_empty() && harness != card_harness && DELEGATE_MODEL_CONF_KEYS.iter().any(|(known, _)| known == token)
        })
        .cloned()
        .collect()
}

/// `_local_conf_key(token_key)` — 운영 토큰 → local.conf 키(두 표에 없으면 소문자).
fn local_conf_key(token_key: &str) -> String {
    table_lookup(&OPERATIONAL_CONF_KEYS, token_key)
        .or_else(|| table_lookup(&DELEGATE_MODEL_CONF_KEYS, token_key))
        .map_or_else(|| token_key.to_lowercase(), str::to_string)
}

// ── 모델 줄 중화 ──

fn delegate_todo_placeholder(token_key: &str) -> &'static str {
    if token_key.starts_with(DELEGATE_REASONING_TOKEN_PREFIX) {
        DELEGATE_REASONING_TODO_PLACEHOLDER
    } else {
        DELEGATE_MODEL_TODO_PLACEHOLDER
    }
}

/// `_delegate_model_todo_tail(conf_key)`.
fn delegate_model_todo_tail(conf_key: &str) -> String {
    let placeholder = if conf_key.ends_with(REASONING_CONF_SUFFIX) { "<추론>" } else { "<모델>" };
    format!("  # TODO: pm config apply --set {conf_key}={placeholder} 을 실행하면 이 줄이 그 값으로 그려진다")
}

/// `_delegate_unused_profile_tail(conf_key, conf_harness, card_harness)`.
fn delegate_unused_profile_tail(conf_key: &str, conf_harness: &str, card_harness: Option<&str>) -> String {
    let card = card_harness.map(|harness| format!(" (이 카드는 {harness})")).unwrap_or_default();
    format!(
        "  # TODO: conf 의 이 역할 하네스는 {conf_harness} 라 미사용 프로필이다{card} — local.conf `{}` 를 이 하네스로 바꾸면 이 줄이 `{conf_key}` 값으로 렌더된다",
        harness_conf_key(conf_key)
    )
}

/// `_model_todo_tail()`.
fn model_todo_tail() -> &'static str {
    "  # TODO: pm config apply --set harness.opencode.pro_model=<provider/model>(예: ollama/glm-5.3:cloud) 을 실행하면 이 줄이 그 값으로 그려진다"
}

/// `_comment_out_model_line(text, token, placeholder, tail)` — 토큰이 든 카드 필드 줄(주석·TODO 없는 줄)을 `# ` 로 주석 처리하고
/// 토큰을 힌트로 바꾼 뒤 줄 끝(`\r\n`·`\n`·없음) 앞에 꼬리를 붙인다.
fn comment_out_model_line(text: &str, token: &str, placeholder: &str, tail: &str) -> (String, bool) {
    if !text.contains(token) {
        return (text.to_string(), false);
    }
    let mut out = String::with_capacity(text.len());
    let mut marked = false;
    for line in py_splitlines(text, true) {
        if line.contains(token) && !line.contains("TODO") && model_field_line_re().is_match(py_lstrip(line)) {
            let stripped = line.trim_end_matches(['\r', '\n']);
            out.push_str("# ");
            out.push_str(&stripped.replace(token, placeholder));
            out.push_str(tail);
            out.push_str(&line[stripped.len()..]);
            marked = true;
        } else {
            out.push_str(line);
        }
    }
    (out, marked)
}

/// `neutralize_model_todo(text)` — 남은 `{{OPENCODE_PRO_MODEL}}` 이 든 카드 필드 줄을 중화한다.
pub fn neutralize_model_todo(text: &str) -> (String, bool) {
    comment_out_model_line(text, OPENCODE_MODEL_TOKEN, MODEL_TODO_PLACEHOLDER, model_todo_tail())
}

/// `neutralize_delegate_model_todo(text, skip_keys, unused_profiles=, card_harness=)` — 남은 위임 토큰의 카드 필드 줄을 중화한다.
/// `skip` 의 토큰은(미사용 프로필이 아니면) 남겨 누출로 드러낸다. 미사용 프로필은 까닭 꼬리를 붙인다.
pub fn neutralize_delegate_model_todo(
    text: &str,
    skip: &[String],
    unused: &[(String, String)],
    card_harness: Option<&str>,
) -> (String, bool) {
    let mut text = text.to_string();
    let mut marked = false;
    for (token_key, conf_key) in DELEGATE_MODEL_CONF_KEYS {
        let unused_harness = pair_lookup(unused, token_key);
        if unused_harness.is_none() && skip.iter().any(|key| key == token_key) {
            continue;
        }
        let tail = match unused_harness {
            Some(harness) => delegate_unused_profile_tail(conf_key, harness, card_harness),
            None => delegate_model_todo_tail(conf_key),
        };
        let (next, changed) = comment_out_model_line(&text, &format!("{{{{{token_key}}}}}"), delegate_todo_placeholder(token_key), &tail);
        text = next;
        marked = marked || changed;
    }
    (text, marked)
}

// ── 채우기와 누출 검사 ──

/// 오류 글의 원본 자리(`f" ({source})" if source else ""` — 빈 글도 없음과 같다).
fn source_place(source: Option<&str>) -> String {
    source.filter(|source| !source.is_empty()).map(|source| format!(" ({source})")).unwrap_or_default()
}

/// `_fill_operational(text, operational)` — 운영 토큰을 값으로 바꾼다. 없는 키는 그대로 두고, 빈 값 키는 바꾸지 않고 돌려준다.
pub fn fill_operational(text: &str, operational: &[(String, String)]) -> (String, Vec<String>) {
    if operational.is_empty() {
        return (text.to_string(), Vec::new());
    }
    let mut text = text.to_string();
    let mut empty_keys = Vec::new();
    for key in operational_keys() {
        let Some(value) = pair_lookup(operational, key) else { continue };
        if value.is_empty() {
            empty_keys.push(key.to_string());
            continue;
        }
        let token = format!("{{{{{key}}}}}");
        if text.contains(&token) {
            text = text.replace(&token, value);
        }
    }
    (text, empty_keys)
}

/// `_assert_no_leak(text, source=, empty_keys=)` — 남은 `{{[A-Z_]+}}` 나 옛 omit 표시가 있으면 `RenderLeakError`.
pub fn assert_no_leak(text: &str, source: Option<&str>, empty_keys: &[String]) -> Result<(), RenderLeakError> {
    let leaked = token_names(text);
    let mut stray: Vec<&str> = Vec::new();
    for found in stray_marker_re().find_iter(text) {
        if !stray.contains(&found.as_str()) {
            stray.push(found.as_str());
        }
    }
    if leaked.is_empty() && stray.is_empty() {
        return Ok(());
    }
    let place = source_place(source);
    let mut parts = Vec::new();
    if !leaked.is_empty() {
        let tokens = leaked.iter().map(|name| format!("{{{{{name}}}}}")).collect::<Vec<_>>().join(", ");
        parts.push(format!(
            "미해소 토큰 잔존: {tokens} — 자족 산출물은 토큰 0 이어야 한다. 템플릿 저자가 새 토큰을 넣었거나 local.conf 채널 등록이 누락됐다."
        ));
        let empty_leaked: Vec<&String> = empty_keys.iter().filter(|key| leaked.contains(key)).collect();
        if !empty_leaked.is_empty() {
            let conf_keys = empty_leaked.iter().map(|key| format!("`{}=`", local_conf_key(key))).collect::<Vec<_>>().join(", ");
            parts.push(format!("위 토큰은 local.conf {conf_keys} 가 빈값이라 미해소 — 값을 채우라."));
        }
    }
    if !stray.is_empty() {
        parts.push(format!(
            "stray omit-marker 잔존: {} — 옛 free-form drop-section 마커(제거)는 어댑터에 절대 없어야 한다.",
            stray.join(", ")
        ));
    }
    Err(RenderLeakError(format!("렌더 산출물{place} 위반 — {}", parts.join(" / "))))
}

// ── 그리기 ──

/// 추론 값 허용집합 조회의 실패 — 확인할 수 없음(하네스 계약 글)과 엔진 오류(Ctrl+C 등).
#[derive(Debug)]
pub enum ReasoningLookupError {
    Contract(String),
    Engine(EngineError),
}

/// 그리기 실패 — 누출·추론 값(`RenderLeakError`), 고쳐 쓰기 횟수(`ValueError`), 엔진 오류.
#[derive(Debug)]
pub enum RenderError {
    Leak(RenderLeakError),
    Value(String),
    Engine(EngineError),
}

impl RenderError {
    /// 오류 종류 이름(Python 예외 이름).
    pub fn type_name(&self) -> &str {
        match self {
            RenderError::Leak(_) => RenderLeakError::TYPE_NAME,
            RenderError::Value(_) => VALUE_ERROR,
            RenderError::Engine(error) => &error.kind,
        }
    }
}

impl From<RenderLeakError> for RenderError {
    fn from(error: RenderLeakError) -> Self {
        RenderError::Leak(error)
    }
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RenderError::Leak(error) => write!(f, "{error}"),
            RenderError::Value(message) => f.write_str(message),
            RenderError::Engine(error) => write!(f, "{}: {}", error.kind, error.detail),
        }
    }
}

const VALUE_ERROR: &str = "값 오류";

/// `render_adapter` 의 입력. `operational`·`empty_keys`·`delegate_harness` 는 토큰 키 기준, `template_dirs` 는 호출 표기 판,
/// `card_path` 는 인스턴스 기준 카드 경로, `source` 는 오류 글에 싣는 원본 표기다.
pub struct RenderInput<'a> {
    pub operational: &'a [(String, String)],
    pub empty_keys: &'a [String],
    pub template_dirs: Option<&'a [String]>,
    pub source: Option<&'a str>,
    pub delegate_harness: &'a [(String, String)],
    pub card_path: Option<&'a str>,
    pub skill_names: &'a [String],
    pub check_reasoning: bool,
}

/// 추론 값 허용집합 조회(하네스, 모델) — 부르는 쪽이 하네스 계약을 붙인다.
pub type ReasoningAllowed<'f> = dyn FnMut(&str, Option<&str>) -> Result<Vec<String>, ReasoningLookupError> + 'f;

/// `_check_card_reasoning_values` — 이 카드에 채울 추론 값(토큰이 글에 있고 값이 비어 있지 않은 것)이 카드 하네스·모델의
/// 허용집합 안인지 본다. 카드 하네스를 판정할 수 없거나 확인할 수 없거나 허용집합 밖이면 `RenderLeakError` 다.
fn check_card_reasoning_values(
    text: &str,
    operational: &[(String, String)],
    card_path: Option<&str>,
    source: Option<&str>,
    reasoning_allowed: &mut ReasoningAllowed,
) -> Result<(), RenderError> {
    let card_harness = card_harness_from_path(card_path);
    let place = source_place(source);
    for (token_key, conf_key) in DELEGATE_MODEL_CONF_KEYS {
        if !token_key.starts_with(DELEGATE_REASONING_TOKEN_PREFIX) {
            continue;
        }
        let Some(value) = pair_lookup(operational, token_key).filter(|value| !value.is_empty()) else { continue };
        if !text.contains(&format!("{{{{{token_key}}}}}")) {
            continue;
        }
        let setting = format!("`{conf_key}={value}`");
        let Some(harness) = card_harness else {
            let shown = card_path.map_or_else(|| "None".to_string(), py_repr_str);
            return Err(RenderLeakError(format!(
                "추론 값 렌더{place} 실패 — 카드 하네스를 판정할 수 없어 {setting} 를 검증할 수 없다(card_path={shown}). 추론 값은 하네스가 정해진 카드에만 채운다."
            ))
            .into());
        };
        let profile = conf_key.rsplit_once('.').map_or(conf_key, |(head, _)| head);
        let model_conf = format!("{profile}{MODEL_CONF_SUFFIX}");
        let model_token = DELEGATE_MODEL_CONF_KEYS.iter().find(|(_, key)| *key == model_conf).map(|(token, _)| *token);
        let model = model_token.and_then(|token| pair_lookup(operational, token)).filter(|model| !model.is_empty());
        let allowed = match reasoning_allowed(harness, model) {
            Ok(allowed) => allowed,
            Err(ReasoningLookupError::Contract(message)) => {
                return Err(RenderLeakError(format!(
                    "추론 값 렌더{place} 실패 — {setting} 를 확인할 수 없다: {message}. opencode 를 이 프로세스에서 실행할 수 있게 하거나 local.conf 의 그 줄을 고친 뒤 다시 실행한다."
                ))
                .into())
            }
            Err(ReasoningLookupError::Engine(error)) => return Err(RenderError::Engine(error)),
        };
        if !allowed.iter().any(|allowed| allowed == value) {
            let subject = model.map_or_else(|| harness.to_string(), |model| format!("{harness} {model}"));
            let shown = if allowed.is_empty() { "없음".to_string() } else { allowed.join(", ") };
            return Err(RenderLeakError(format!(
                "추론 값 렌더{place} 실패 — {setting} 는 {subject} 허용집합({shown}) 밖이다. 하네스는 허용집합 밖 값을 오류 없이 버리므로 카드에 싣지 않고 멈춘다. 저장이면 허용집합 안 값을 고르거나 비운다. 갱신 중이면 local.conf 의 그 줄을 고치거나, OpenCode variant 처럼 모델마다 허용집합이 다른 값은 pm config update 를 다시 실행한다(새 갱신기의 conf 이관이 그 줄을 지우고 알린다)."
            ))
            .into());
        }
    }
    Ok(())
}

/// `render_adapter(home, template_text, operational, …)` — (1) 미사용 프로필 토큰을 운영 값에서 빼고 (2) 호출 표기 판이 있으면
/// 호출 표기를 바꾸고 (3) `check_reasoning` 이면 채울 추론 값을 확인하고 (4) 운영 값을 채운 뒤 (5) opencode 모델 줄(빈 값으로
/// 적힌 것이 아니면)과 (6) 위임 모델 줄을 중화하고 (7) 남은 토큰·옛 omit 표시를 누출로 거절한다.
pub fn render_adapter(text: &str, input: &RenderInput, reasoning_allowed: &mut ReasoningAllowed) -> Result<String, RenderError> {
    let unused = unused_delegate_profiles(input.card_path, input.delegate_harness);
    let operational: Vec<(String, String)> = input
        .operational
        .iter()
        .filter(|(key, _)| !unused.iter().any(|(token, _)| token == key))
        .cloned()
        .collect();
    let result = match input.template_dirs {
        Some(dirs) => {
            let dirs: Vec<&str> = dirs.iter().map(String::as_str).collect();
            render_skill_entry_notation(text, &dirs, input.source, input.skill_names)?
        }
        None => text.to_string(),
    };
    if input.check_reasoning {
        check_card_reasoning_values(&result, &operational, input.card_path, input.source, reasoning_allowed)?;
    }
    let (result, detected_empty) = fill_operational(&result, &operational);
    let mut all_empty: Vec<String> = Vec::new();
    for key in input.empty_keys.iter().chain(&detected_empty) {
        if !all_empty.contains(key) {
            all_empty.push(key.clone());
        }
    }
    let result = if all_empty.iter().any(|key| key == OPENCODE_MODEL_KEY) { result } else { neutralize_model_todo(&result).0 };
    let (result, _) = neutralize_delegate_model_todo(&result, &all_empty, &unused, card_harness_from_path(input.card_path));
    assert_no_leak(&result, input.source, &all_empty)?;
    Ok(result)
}

// ── local.conf 값에서 운영 값 ──

/// `_local_conf_operational_map()` — local.conf 키 → 운영 토큰. 고정 넷(`OPERATIONAL_CONF_KEYS` 를 뒤집음) 뒤 위임 표.
pub fn local_conf_operational_map() -> Vec<(String, String)> {
    OPERATIONAL_CONF_KEYS
        .iter()
        .chain(DELEGATE_MODEL_CONF_KEYS.iter())
        .map(|(token, conf_key)| (conf_key.to_string(), token.to_string()))
        .collect()
}

/// `_operational_from_local_conf(conf)` — (운영 값, 빈 값이라 뺀 토큰). 없는 키는 둘 다에 없다.
pub fn operational_from_local_conf(conf: &[(String, String)]) -> (Vec<(String, String)>, Vec<String>) {
    let mut operational = Vec::new();
    let mut empty_keys = Vec::new();
    for (conf_key, token_key) in local_conf_operational_map() {
        let Some(value) = pair_lookup(conf, &conf_key) else { continue };
        if value.is_empty() {
            empty_keys.push(token_key);
        } else {
            operational.push((token_key, value.to_string()));
        }
    }
    (operational, empty_keys)
}

/// `_delegate_harness_from_local_conf(conf)` — 위임 토큰 → 그 프로필의 conf 하네스(값이 있는 것만, 위임 표 차례).
pub fn delegate_harness_from_local_conf(conf: &[(String, String)]) -> Vec<(String, String)> {
    delegate_harness_conf_keys()
        .into_iter()
        .filter_map(|(token, conf_key)| {
            pair_lookup(conf, &conf_key).filter(|value| !value.is_empty()).map(|value| (token.to_string(), value.to_string()))
        })
        .collect()
}

// ── 평탄 명령과 codex 상세 ──

const FLAT_COMMAND_DIR: &str = ".opencode/command";
const FLAT_COMMAND_SUFFIX: &str = ".md";
const FLAT_COMMAND_DETAIL_LINK: &str = "[references/operational-details.md](references/operational-details.md)";
const FLAT_COMMAND_ARGUMENTS_SECTION: &str = "\n## 이번 호출 인자\n\n`$ARGUMENTS` — 사용자가 슬래시 명령 뒤에 준 값이다(하네스가 치환한다). 비어 있으면 인자 없이 부른 것이다. 이 카드가 인자를 받는 진입이면 그 값을 그대로 backbone 에 넘기고, 인자를 받지 않는 진입이면 값이 붙어 온 것을 사용자에게 알리고 인자 없이 다시 부르게 안내한다.\n";
/// codex 상세 고쳐 쓰기 대상(`_CODEX_OPERATIONAL_PATHS`).
const CODEX_OPERATIONAL_PATHS: [(&str, &str); 2] = [
    ("pm-dev-delegate", ".agents/skills/pm-dev-delegate/references/operational-details.md"),
    ("pm-review", ".agents/skills/pm-review/references/operational-details.md"),
];
const CODEX_DEV_DELEGATE_REWRITES: [(&str, &str); 3] = [
    (
        "> 아래 절은 상시 카드에서 분리한 원문이다. 해당 상황에서만 읽는다.",
        "> 아래 절은 Codex 상시 카드에서 분리한 원문이다. 해당 상황에서만 읽는다.",
    ),
    (".claude/agents/developer.md", ".codex/agents/developer.toml"),
    (".claude/agents/code-reviewer.md", ".codex/agents/code-reviewer.toml"),
];
const CODEX_REVIEW_REWRITE: (&str, &str) = (
    "**Claude PM은 이 문서의 `pm additional-reviewer` 실 실행 커맨드를 Bash 툴로 호출할 때\n`timeout: 29300000`(ms)을 반드시 명시한다.** 이는 CLI `--timeout`(리뷰어 벽시계)이 아니라\n호출층 Bash 툴 파라미터다. Windows 진입 규약은 상시 `SKILL.md`에 남아 있다.",
    "Codex 전용 실행 규율과 환경별 명령 문법은 상시 `SKILL.md`가 단일 진실이다.",
);

/// pathlib `PurePosixPath(text)` 의 (절대 여부, 마디) — 빈 마디와 `.` 마디를 뺀다.
fn posix_parts(text: &str) -> (bool, Vec<&str>) {
    (text.starts_with('/'), text.split('/').filter(|part| !part.is_empty() && *part != ".").collect())
}

/// `_flat_command_skill_name(relpath)` — `.opencode/command/<이름>.md` 이면 이름(pathlib 의 parent·suffix·stem 규칙).
pub fn flat_command_skill_name(dest_rel: &str) -> Option<String> {
    let normalized = dest_rel.replace('\\', "/");
    let (absolute, parts) = posix_parts(&normalized);
    let (name, parent) = parts.split_last()?;
    let parent = format!("{}{}", if absolute { "/" } else { "" }, parent.join("/"));
    let dot = name.rfind('.').filter(|index| *index > 0 && *index < name.len() - 1)?;
    (parent == FLAT_COMMAND_DIR && &name[dot..] == FLAT_COMMAND_SUFFIX).then(|| name[..dot].to_string())
}

/// `_render_flat_command_reference(text, skill_name)` — 상세 링크(정확히 하나)를 스킬 자리로 고쳐 쓰고 인자 절을 붙인다.
pub fn render_flat_command_reference(text: &str, skill: &str) -> Result<String, RenderError> {
    let count = text.matches(FLAT_COMMAND_DETAIL_LINK).count();
    if count != 1 {
        return Err(RenderError::Value(format!(
            "OpenCode flat command {} operational detail 링크가 정확히 1개가 아니다: {count}",
            py_repr_str(skill)
        )));
    }
    let target = format!("[references/operational-details.md](../../.claude/skills/{skill}/references/operational-details.md)");
    Ok(text.replace(FLAT_COMMAND_DETAIL_LINK, &target) + FLAT_COMMAND_ARGUMENTS_SECTION)
}

/// `_codex_operational_skill_name(relpath)` — codex 상세 고쳐 쓰기 대상 경로면 그 스킬 이름.
pub fn codex_operational_skill_name(dest_rel: &str) -> Option<&'static str> {
    let normalized = dest_rel.replace('\\', "/");
    let normalized = normalized.trim_matches('/');
    CODEX_OPERATIONAL_PATHS.iter().find(|(_, path)| *path == normalized).map(|(skill, _)| *skill)
}

/// `_replace_exactly_once(text, old, new, label=)`.
fn replace_exactly_once(text: &str, old: &str, new: &str, label: &str) -> Result<String, RenderError> {
    let count = text.matches(old).count();
    if count != 1 {
        return Err(RenderError::Value(format!("{label} rewrite 입력이 정확히 1개가 아니다: {count}")));
    }
    Ok(text.replace(old, new))
}

/// `_render_codex_operational_detail(text, skill_name)` — 공유 상세 문서를 Codex 판으로 최소 변환한다(원문이 정확히 한 번).
pub fn render_codex_operational_detail(text: &str, skill: &str) -> Result<String, RenderError> {
    match skill {
        "pm-dev-delegate" => {
            let mut text = text.to_string();
            for (old, new) in CODEX_DEV_DELEGATE_REWRITES {
                text = replace_exactly_once(&text, old, new, skill)?;
            }
            Ok(text)
        }
        "pm-review" => replace_exactly_once(text, CODEX_REVIEW_REWRITE.0, CODEX_REVIEW_REWRITE.1, skill),
        other => Err(RenderError::Value(format!("미등록 Codex operational detail: {other}"))),
    }
}

// ── 그리기 갈래 ──

/// 출하 파일 하나를 내는 방식 — 전면(운영 값까지), 최소(호출 표기·평탄 명령·codex 상세만), 복사(바이트 그대로).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawKind {
    Full,
    Minimal,
    Copy,
}

/// 그리기 갈래와 그 입력(`update_plan.plan` 이 `_RenderDst` 에 싣는 값).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draw {
    pub kind: DrawKind,
    pub notation: Option<Vec<String>>,
    pub flat_command: Option<String>,
    pub codex_detail: Option<&'static str>,
}

/// 호출 표기를 관리하는 공유 wiki 접두.
const NOTATION_MANAGED_PREFIX: &str = ".project_manager/wiki/";

/// `update_plan.plan` 의 갈래 판정 — 전면: 항목 `@render` 이고 UTF-8 글. 최소: 전면이 아니고 (항목 `@render` 이거나 dest 가 공유
/// wiki 아래) UTF-8 글이고 호출 표기 판·평탄 명령(항목 경로 = dest)·codex 상세 가운데 하나가 있음. 나머지는 복사.
pub fn draw_for(entry: &ManifestEntry, dest_rel: &str, is_text: bool, notation: Option<&[String]>) -> Draw {
    let dest_norm = dest_rel.replace('\\', "/");
    let flat_command = if entry.path.replace('\\', "/") == dest_norm { flat_command_skill_name(dest_rel) } else { None };
    let codex_detail = codex_operational_skill_name(dest_rel);
    let full = entry.render && is_text;
    let notation_managed = entry.render || dest_norm.starts_with(NOTATION_MANAGED_PREFIX);
    let minimal = !full && notation_managed && is_text && (notation.is_some() || flat_command.is_some() || codex_detail.is_some());
    let kind = if full {
        DrawKind::Full
    } else if minimal {
        DrawKind::Minimal
    } else {
        DrawKind::Copy
    };
    match kind {
        DrawKind::Copy => Draw { kind, notation: None, flat_command: None, codex_detail: None },
        _ => Draw { kind, notation: notation.map(<[String]>::to_vec), flat_command, codex_detail },
    }
}

/// 전면·최소 그리기의 끝 — 평탄 명령, codex 상세 고쳐 쓰기.
fn rewrite_after(text: String, draw: &Draw) -> Result<String, RenderError> {
    let text = match &draw.flat_command {
        Some(skill) => render_flat_command_reference(&text, skill)?,
        None => text,
    };
    match draw.codex_detail {
        Some(skill) => render_codex_operational_detail(&text, skill),
        None => Ok(text),
    }
}

/// 최소 그리기(갱신 적용의 호출 표기·평탄 명령·codex 상세) — 운영 값은 건드리지 않는다.
pub fn render_minimal(text: &str, source: &str, draw: &Draw, skill_names: &[String]) -> Result<String, RenderError> {
    let text = match &draw.notation {
        Some(dirs) => {
            let dirs: Vec<&str> = dirs.iter().map(String::as_str).collect();
            render_skill_entry_notation(text, &dirs, Some(source), skill_names)?
        }
        None => text.to_string(),
    };
    rewrite_after(text, draw)
}

/// 판 그리기 — 뿌리 원본 행이 판 폴더 자리에 내는 바이트(빌드가 출하 표에 넣는다). 행이 `@render` 이고 UTF-8 글이면 그 판의 호출
/// 표기·평탄 명령·codex 상세만 그리고(개행은 LF), 아니면 바이트 그대로다. 운영 값 자리 표시는 남긴다.
pub fn template_copy_bytes(
    entry: &ManifestEntry,
    dest_rel: &str,
    source_key: &str,
    template_dir: &str,
    bytes: &[u8],
    skill_names: &[String],
) -> Result<Vec<u8>, RenderError> {
    match std::str::from_utf8(bytes) {
        Ok(text) if entry.render => {
            let draw = draw_for(entry, dest_rel, true, Some(&[template_dir.to_string()]));
            Ok(render_minimal(&normalized_newlines(text), source_key, &draw, skill_names)?.into_bytes())
        }
        _ => Ok(bytes.to_vec()),
    }
}

/// 전면 그리기(`_render_text` 의 글 부분) — conf 에서 운영 값·빈 키·위임 하네스를 얻어 `render_adapter` 뒤 평탄 명령·codex 상세를
/// 고쳐 쓴다. 원본 글은 부르는 쪽이 UTF-8 로 읽고 개행을 LF 로 바꾼 것이다.
#[allow(clippy::too_many_arguments)]
pub fn render_full_text(
    text: &str,
    source: &str,
    conf: &[(String, String)],
    draw: &Draw,
    card_path: Option<&str>,
    check_reasoning: bool,
    skill_names: &[String],
    reasoning_allowed: &mut ReasoningAllowed,
) -> Result<String, RenderError> {
    let (operational, empty_keys) = operational_from_local_conf(conf);
    let delegate_harness = delegate_harness_from_local_conf(conf);
    let input = RenderInput {
        operational: &operational,
        empty_keys: &empty_keys,
        template_dirs: draw.notation.as_deref(),
        source: Some(source),
        delegate_harness: &delegate_harness,
        card_path,
        skill_names,
        check_reasoning,
    };
    rewrite_after(render_adapter(text, &input, reasoning_allowed)?, draw)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    /// 손 검사 경계: 이름 길이 겹침(긴 이름이 먼저), 링크 대상 `](` 뒤, 확장자 `.md`, 앞 글자 조건.
    #[test]
    fn hand_matching_boundaries() {
        let skills = names(&["pm", "pm-x"]);
        let render = |text: &str| render_skill_entry_notation(text, &["codex"], None, &skills).unwrap();
        assert_eq!(render("run /pm-x now"), "run $pm-x now");
        assert_eq!(render("see [a](/pm-x) and /pm.md, a/pm"), "see [a](/pm-x) and /pm.md, a/pm");
        assert_eq!(render("`/pm arg` and `/pm-x`"), "`$pm arg` and `$pm-x`");
        assert_eq!(render("end /pm."), "end $pm.");
    }

    /// 카드 필드 줄 판정은 표의 필드 이름 넷과 `\s*[:=]` 만 받는다(Python `test_card_field_table_is_per_adapter_dir` 의 줄 부분,
    /// `test_opencode_pro_model_in_operational_keys`).
    #[test]
    fn card_field_line_cases() {
        for line in ["model: x", "effort = x", "model_reasoning_effort=x", "variant :x", "model\t: x"] {
            assert!(model_field_line_re().is_match(line), "{line}");
        }
        for line in ["efforts: x", "modelx: x", " model: x", "# model: x", "mode: x"] {
            assert!(!model_field_line_re().is_match(line), "{line}");
        }
        assert!(operational_keys().contains(&"OPENCODE_PRO_MODEL"));
        assert_eq!(CARD_FIELD_TOKEN_PREFIXES.map(|(dir, _)| dir), CARD_HARNESS_BY_ADAPTER_DIR.map(|(dir, _)| dir));
    }

    /// 호출 표기 두 표가 판 표(`HARNESS_TEMPLATE_DIRS`)의 판 이름을 모두 가진다(Python
    /// `test_measured_entry_notation_table_covers_derived_harness_list`).
    #[test]
    fn entry_prefix_table_covers_template_dirs() {
        for (_, dirs) in crate::install_rules::HARNESS_TEMPLATE_DIRS {
            for dir in dirs {
                assert!(table_get(&SKILL_ENTRY_PREFIX_BY_TEMPLATE_DIR, dir).is_some(), "{dir}");
                assert!(table_get(&HARNESS_LABEL_BY_TEMPLATE_DIR, dir).is_some(), "{dir}");
            }
        }
    }

    /// 판 그리기: `@render` 행은 호출 표기·평탄 명령·codex 상세만 그리고 운영 값 자리 표시를 남기며, `@render` 아닌 행과 UTF-8 이 아닌
    /// 바이트는 그대로다.
    #[test]
    fn template_copy_draws_only_the_template_notation() {
        use crate::manifest_rules::parse_manifest_line;
        let skills = names(&["pm-x", "pm-review"]);
        let copy = |row: &str, dest: &str, dir: &str, text: &str| {
            let entry = parse_manifest_line(row).unwrap();
            String::from_utf8(template_copy_bytes(&entry, dest, "src.md", dir, text.as_bytes(), &skills).unwrap()).unwrap()
        };
        let card = "`/pm-x` {{PROJECT_NAME}}\r\n";
        assert_eq!(copy(".agents/skills @render @source=.claude/skills", ".agents/skills/pm-x/SKILL.md", "codex", card), "`$pm-x` {{PROJECT_NAME}}\n");
        assert_eq!(copy(".claude/skills @render", ".claude/skills/pm-x/SKILL.md", "opencode", card), "`/pm-x` {{PROJECT_NAME}}\n");
        assert_eq!(copy(".project_manager/wiki/pm_role.md", ".project_manager/wiki/pm_role.md", "codex", card), card);

        let command_row = ".opencode/command/pm-x.md @render @source=.claude/skills/pm-x/SKILL.md";
        let linked = format!("see {FLAT_COMMAND_DETAIL_LINK}\n");
        let command = copy(command_row, ".opencode/command/pm-x.md", "opencode", &linked);
        assert!(command.contains("../../.claude/skills/pm-x/references/operational-details.md") && command.ends_with(FLAT_COMMAND_ARGUMENTS_SECTION), "{command}");
        let row = parse_manifest_line(command_row).unwrap();
        assert!(template_copy_bytes(&row, ".opencode/command/pm-x.md", "src.md", "opencode", b"no link\n", &skills).is_err());

        let detail_row = ".agents/skills @render @source=.claude/skills";
        let detail = copy(detail_row, CODEX_OPERATIONAL_PATHS.iter().find(|(skill, _)| *skill == "pm-review").unwrap().1, "codex", CODEX_REVIEW_REWRITE.0);
        assert_eq!(detail, CODEX_REVIEW_REWRITE.1);

        let row = parse_manifest_line(detail_row).unwrap();
        assert_eq!(template_copy_bytes(&row, ".agents/skills/x.bin", "x.bin", "codex", b"\xff\r\n", &skills).unwrap(), b"\xff\r\n");
    }
}
