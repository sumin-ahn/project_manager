//! 출하 파일 그리기 규칙 (Python `domain/render_rules.py`, `app/adapter_render.py`, `app/update_render.py` 의 순수 부분, `app/render_lint.py` 의
//! `_RENDER_TOKEN_RE`): 운영 토큰 채우기, 값이 없는 opencode 모델 줄 중화, 남은 토큰 검사, local.conf 값에서 운영 값 얻기, 명령 파일의 인자
//! 줄, 그리기 갈래.

use crate::conf_schema::OPERATIONAL_CONF_KEYS;
use crate::manifest_rules::ManifestEntry;
use crate::markdown_text::normalized_newlines;
use pm_pycompat::pyfmt::{py_lstrip, py_splitlines};
use regex::Regex;
use std::collections::BTreeSet;
use std::fmt;
use std::sync::OnceLock;

/// 렌더가 자족 산출물 조건을 어겼다(남은 토큰·옛 omit 표시).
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

/// `sorted(set(_RENDER_TOKEN_RE.findall(text)))`.
pub fn render_tokens(text: &str) -> Vec<String> {
    token_re().find_iter(text).map(|m| m.as_str().to_string()).collect::<BTreeSet<_>>().into_iter().collect()
}

// ── 운영 토큰 ──

/// clone 마다 그리는 유일한 파일. OpenCode 의 PM 에이전트 정의이고 모델 값을 이 PC 의 local.conf 가 정한다.
pub const PM_CARD_REL: &str = ".opencode/agents/pm.md";
/// opencode 모델 토큰의 키와 토큰(`_OPENCODE_MODEL_KEY`, `OPENCODE_MODEL_TOKEN`).
const OPENCODE_MODEL_KEY: &str = "OPENCODE_PRO_MODEL";
const OPENCODE_MODEL_TOKEN: &str = "{{OPENCODE_PRO_MODEL}}";
/// 중화한 줄에 남기는 형식 힌트.
const MODEL_TODO_PLACEHOLDER: &str = "<provider/model>";
/// 운영 토큰(`OPERATIONAL_KEYS`).
pub fn operational_keys() -> [&'static str; 4] {
    OPERATIONAL_CONF_KEYS.map(|(token, _)| token)
}

fn pair_lookup<'p>(pairs: &'p [(String, String)], key: &str) -> Option<&'p str> {
    pairs.iter().find(|(name, _)| name == key).map(|(_, value)| value.as_str())
}

/// 모델을 적는 줄(`model\s*[:=]` 로 시작).
fn model_field_line_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\Amodel\s*[:=]").expect("고정 정규식"))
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

/// `_local_conf_key(token_key)` — 운영 토큰 → local.conf 키(표에 없으면 소문자).
fn local_conf_key(token_key: &str) -> String {
    OPERATIONAL_CONF_KEYS.iter().find(|(token, _)| *token == token_key).map_or_else(|| token_key.to_lowercase(), |(_, key)| key.to_string())
}

// ── 모델 줄 중화 ──

/// `_model_todo_tail()`.
fn model_todo_tail() -> &'static str {
    "  # TODO: pm config apply --set harness.opencode.pro_model=<provider/model>(예: ollama/glm-5.3:cloud) 을 실행하면 이 줄이 그 값으로 그려진다"
}

/// `_comment_out_model_line(text, token, placeholder, tail)` — 토큰이 든 모델 줄(주석·TODO 없는 줄)을 `# ` 로 주석 처리하고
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

/// `neutralize_model_todo(text)` — 남은 `{{OPENCODE_PRO_MODEL}}` 이 든 모델 줄을 중화한다.
pub fn neutralize_model_todo(text: &str) -> (String, bool) {
    comment_out_model_line(text, OPENCODE_MODEL_TOKEN, MODEL_TODO_PLACEHOLDER, model_todo_tail())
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

/// `render_adapter` — (1) 운영 값을 채우고 (2) opencode 모델 줄(빈 값으로 적힌 것이 아니면)을 중화하고 (3) 남은 토큰·옛 omit 표시를 누출로
/// 거절한다. `operational`·`empty_keys` 는 토큰 키 기준, `source` 는 오류 글에 싣는 원본 표기다.
pub fn render_adapter(text: &str, operational: &[(String, String)], empty_keys: &[String], source: Option<&str>) -> Result<String, RenderLeakError> {
    let (result, detected_empty) = fill_operational(text, operational);
    let mut all_empty: Vec<String> = Vec::new();
    for key in empty_keys.iter().chain(&detected_empty) {
        if !all_empty.contains(key) {
            all_empty.push(key.clone());
        }
    }
    let result = if all_empty.iter().any(|key| key == OPENCODE_MODEL_KEY) { result } else { neutralize_model_todo(&result).0 };
    assert_no_leak(&result, source, &all_empty)?;
    Ok(result)
}

// ── local.conf 값에서 운영 값 ──

/// `_operational_from_local_conf(conf)` — (운영 값, 빈 값이라 뺀 토큰). 없는 키는 둘 다에 없다.
pub fn operational_from_local_conf(conf: &[(String, String)]) -> (Vec<(String, String)>, Vec<String>) {
    let mut operational = Vec::new();
    let mut empty_keys = Vec::new();
    for (token_key, conf_key) in OPERATIONAL_CONF_KEYS {
        let Some(value) = pair_lookup(conf, conf_key) else { continue };
        if value.is_empty() {
            empty_keys.push(token_key.to_string());
        } else {
            operational.push((token_key.to_string(), value.to_string()));
        }
    }
    (operational, empty_keys)
}

// ── OpenCode 의 명령 파일 ──

const FLAT_COMMAND_DIR: &str = ".opencode/command";
const FLAT_COMMAND_SUFFIX: &str = ".md";
/// OpenCode 는 `$ARGUMENTS` 가 없는 명령 파일에는 이름 뒤의 글을 넣지 않는다.
const FLAT_COMMAND_ARGUMENTS_SECTION: &str = "\n이름 뒤에 적은 글(비어 있으면 없음): `$ARGUMENTS`\n";

/// pathlib `PurePosixPath(text)` 의 (절대 여부, 마디) — 빈 마디와 `.` 마디를 뺀다.
fn posix_parts(text: &str) -> (bool, Vec<&str>) {
    (text.starts_with('/'), text.split('/').filter(|part| !part.is_empty() && *part != ".").collect())
}

/// `.opencode/command/<이름>.md` 자리인가(pathlib 의 parent·suffix 규칙).
pub fn is_flat_command(dest_rel: &str) -> bool {
    let normalized = dest_rel.replace('\\', "/");
    let (absolute, parts) = posix_parts(&normalized);
    let Some((name, parent)) = parts.split_last() else { return false };
    let parent = format!("{}{}", if absolute { "/" } else { "" }, parent.join("/"));
    parent == FLAT_COMMAND_DIR && name.rfind('.').is_some_and(|dot| dot > 0 && &name[dot..] == FLAT_COMMAND_SUFFIX)
}

// ── 그리기 갈래 ──

/// 출하 파일 하나를 내는 방식 — 전면(운영 값을 채움), 복사(바이트 그대로).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawKind {
    Full,
    Copy,
}

/// 그리기 갈래와, OpenCode 의 명령 파일이라 인자 줄을 붙이는가.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Draw {
    pub kind: DrawKind,
    pub flat_command: bool,
}

/// 갈래 판정 — 전면: 항목 `@render` 이고 UTF-8 글. 나머지는 복사. 명령 파일은 항목 경로가 곧 dest 일 때다.
pub fn draw_for(entry: &ManifestEntry, dest_rel: &str, is_text: bool) -> Draw {
    if !(entry.render && is_text) {
        return Draw { kind: DrawKind::Copy, flat_command: false };
    }
    let own_row = entry.path.replace('\\', "/") == dest_rel.replace('\\', "/");
    Draw { kind: DrawKind::Full, flat_command: own_row && is_flat_command(dest_rel) }
}

fn with_arguments(text: String, draw: &Draw) -> String {
    if draw.flat_command { text + FLAT_COMMAND_ARGUMENTS_SECTION } else { text }
}

/// 뿌리 원본 행이 판 폴더 자리에 내는 바이트(빌드가 출하 표에 넣는다). 행이 `@render` 이고 UTF-8 글이면 개행을 LF 로 맞추고 명령 파일에
/// 인자 줄을 붙이며, 아니면 바이트 그대로다. 운영 값 자리 표시는 남긴다.
pub fn template_copy_bytes(entry: &ManifestEntry, dest_rel: &str, bytes: &[u8]) -> Vec<u8> {
    let draw = draw_for(entry, dest_rel, true);
    match std::str::from_utf8(bytes) {
        Ok(text) if draw.kind == DrawKind::Full => with_arguments(normalized_newlines(text), &draw).into_bytes(),
        _ => bytes.to_vec(),
    }
}

/// 전면 그리기(`_render_text` 의 글 부분) — conf 에서 얻은 운영 값으로 `render_adapter` 를 돌린 뒤 명령 파일에 인자 줄을 붙인다. 원본 글은
/// 부르는 쪽이 UTF-8 로 읽고 개행을 LF 로 바꾼 것이다.
pub fn render_full_text(text: &str, source: &str, conf: &[(String, String)], draw: &Draw) -> Result<String, RenderLeakError> {
    let (operational, empty_keys) = operational_from_local_conf(conf);
    Ok(with_arguments(render_adapter(text, &operational, &empty_keys, Some(source))?, draw))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 모델 줄 판정은 필드 이름 `model` 과 `\s*[:=]` 만 받는다.
    #[test]
    fn model_line_cases() {
        for line in ["model: x", "model=x", "model\t: x"] {
            assert!(model_field_line_re().is_match(line), "{line}");
        }
        for line in ["modelx: x", " model: x", "# model: x", "mode: x"] {
            assert!(!model_field_line_re().is_match(line), "{line}");
        }
    }

    /// 전면 그리기는 운영 값을 채운 뒤 명령 파일에 인자 줄을 붙인다.
    #[test]
    fn full_draw_fills_values_then_adds_the_arguments() {
        let conf = [("project.name".to_string(), "Demo".to_string())];
        let out = render_full_text("# {{PROJECT_NAME}}\n", "k", &conf, &Draw { kind: DrawKind::Full, flat_command: true }).unwrap();
        assert_eq!(out, "# Demo\n\n이름 뒤에 적은 글(비어 있으면 없음): `$ARGUMENTS`\n");
    }

    /// `@render` 행은 줄 끝을 LF 로 맞추고 명령 파일에만 인자 줄을 붙인다. 스킬 이름과 운영 값 자리는 그대로다. `@render` 아닌 행과 UTF-8 이
    /// 아닌 바이트는 그대로다.
    #[test]
    fn root_copies_keep_their_bytes_except_the_command_arguments() {
        use crate::manifest_rules::parse_manifest_line;
        let copy = |row: &str, dest: &str, bytes: &[u8]| template_copy_bytes(&parse_manifest_line(row).unwrap(), dest, bytes);
        let card = "`/pm-qa` {{PROJECT_NAME}}\r\n".as_bytes();
        let unix = b"`/pm-qa` {{PROJECT_NAME}}\n";
        for root in [".agents/skills", ".claude/skills"] {
            assert_eq!(copy(&format!("{root} @render @source=.claude/skills"), &format!("{root}/pm-qa/SKILL.md"), card), unix, "{root}");
        }
        assert_eq!(copy(".project_manager/wiki/pm_role.md", ".project_manager/wiki/pm_role.md", card), card);
        let row = ".opencode/command/pm-qa.md @render @source=.claude/skills/pm-qa/SKILL.md";
        assert_eq!(copy(row, ".opencode/command/pm-qa.md", card), [unix, FLAT_COMMAND_ARGUMENTS_SECTION.as_bytes()].concat());
        assert_eq!(copy(".agents/skills @render @source=.claude/skills", ".agents/skills/x.bin", b"\xff\r\n"), b"\xff\r\n");
    }
}
