//! 스킬 호출 표기 렌더와 미해소 토큰 찾기 (Python `domain/render_rules.py` 의 `render_skill_entry_notation`·표 둘,
//! `app/render_lint.py` 의 `_RENDER_TOKEN_RE`).
//!
//! Python 정규식 넷은 앞뒤 둘러보기와 뒤 참조를 써서 regex crate 로 옮길 수 없다. 같은 판정을 손으로 한다: 글을 왼쪽부터
//! 보며 시작 글자 자리마다 앞 조건을 보고, 스킬 이름을 길이 내림 순서(같은 길이는 입력 순서)로 대 보아 뒤 조건까지 맞는
//! 첫 이름을 고른다(Python 의 되짚기가 같은 자리에서 다음 이름을 시도하는 것과 같다). 인자 꼴 `[ \t][^`\n]*` 다음 닫는
//! 백틱은 인자 안에 백틱이 없어 되짚기 갈래가 없다. 한 글자 `\w` 판정은 regex crate 의 `\w` 다(공통 규칙).

use regex::Regex;
use std::collections::BTreeSet;
use std::sync::OnceLock;

/// 스킬 호출 표기 — 키는 `templates/` 아래 실제 폴더 이름.
pub const SKILL_ENTRY_PREFIX_BY_TEMPLATE_DIR: [(&str, &str); 3] = [("claude_code", "/"), ("codex", "$"), ("opencode", "/")];
/// 병기 라벨.
pub const HARNESS_LABEL_BY_TEMPLATE_DIR: [(&str, &str); 3] = [("claude_code", "claude"), ("codex", "codex"), ("opencode", "opencode")];
/// 병기 라벨 자리에 올 수 있는 이름(`(?:claude|codex|opencode)`).
const LABEL_WORDS: [&str; 3] = ["claude", "codex", "opencode"];
const LABEL_JOINER: &str = "·";
const GROUP_JOINER: &str = " / ";

/// 렌더가 자족 산출물 조건을 어겼다(미등록 템플릿 표기).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderLeakError(pub String);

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

/// `\((?:claude|codex|opencode)(?:·(?:claude|codex|opencode))*\)` — 맞으면 끝 자리.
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
}
