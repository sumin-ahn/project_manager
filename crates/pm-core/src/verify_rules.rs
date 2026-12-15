//! 검증 값 표기 (Python `domain/verify_rules.py`).
//!
//! 검증 값은 슬롯 층(대여 행 `verify`)과 저장소 층(`areas.md` 열 `verify`)에 적는 글 하나다. 상태는 셋이다: 정하지 않음
//! (빈 값·칸 없음), 없음(`none`), 명령 실행(`command: <명령>`). 첫 `:` 앞이 방법 이름(소문자)이고 뒤가 명령이다.

use pm_pycompat::pyfmt::{py_repr_str, py_splitlines, py_strip};
use pm_pycompat::pyjson::JValue;

/// 검증 값의 층(Python `LAYER_SLOT`·`LAYER_REPO`). 모르는 층은 열거형이라 생기지 않는다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    Slot,
    Repo,
}

impl Layer {
    /// 층 이름(`slot`, `repo`).
    pub fn name(self) -> &'static str {
        match self {
            Layer::Slot => "slot",
            Layer::Repo => "repo",
        }
    }

    /// 오류 글의 층 이름(`_LAYER_LABELS`).
    pub fn label(self) -> &'static str {
        match self {
            Layer::Slot => "슬롯 값",
            Layer::Repo => "저장소 값",
        }
    }
}

pub const METHOD_NONE: &str = "none";
pub const METHOD_COMMAND: &str = "command";
const METHOD_SEPARATOR: char = ':';
/// 다음 판(사용자 확인)에서 받을 방법 이름 — 이번 판은 모르는 방법으로 거절하고 안내만 붙인다.
const NEXT_VERSION_METHODS: [&str; 2] = ["user", "command+user"];
/// 저장소 값은 areas.md 표 칸에 들어간다 — 칸 구분자를 쓰면 표가 깨진다.
const REPO_CELL_SEPARATOR: char = '|';

const REASON_LINE_BREAK: &str = "검증 값에 줄바꿈을 쓸 수 없다. 명령은 한 줄이다(여러 줄이면 저장소 안 스크립트로 감싼다).";
const REASON_EMPTY_COMMAND: &str = "`command:` 뒤 명령이 비었다. `command: <명령>` 으로 적는다.";
const REASON_NONE_WITH_TEXT: &str =
    "`none` 은 명령을 받지 않는다. 검증이 없으면 `none`, 있으면 `command: <명령>` 이다.";
const REASON_NEXT_VERSION: &str = " 사용자 확인은 다음 판에서 받는다.";
const REASON_REPO_PIPE: &str =
    "저장소 값에는 파이프 문자(`areas.md` 표 칸 구분자)를 쓸 수 없다. 명령을 저장소 안 스크립트로 감싼다.";

/// 파서를 통과한 검증 값(Python `VerifyValue`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyValue {
    None,
    Command(String),
}

/// 적용 값과 출처(Python `Resolved`). 출처 None 은 정하지 않음이다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub value: Option<VerifyValue>,
    pub source: Option<Layer>,
}

/// 검증 값 표기가 틀렸다(Python `VerifyNotationError`). 저장된 값을 읽다 만난 오류는 `target`(슬롯 경로 또는 저장소 이름)을 붙인다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyNotationError {
    pub layer: Layer,
    pub text: String,
    pub reason: String,
    pub target: Option<String>,
}

impl VerifyNotationError {
    pub const TYPE_NAME: &'static str = "VerifyNotationError";

    fn new(layer: Layer, text: &str, reason: impl Into<String>) -> Self {
        VerifyNotationError { layer, text: text.to_string(), reason: reason.into(), target: None }
    }

    /// 같은 오류에 위치(`target`)를 붙인 새 오류.
    pub fn with_target(&self, target: &str) -> Self {
        VerifyNotationError { target: Some(target.to_string()), ..self.clone() }
    }
}

impl std::fmt::Display for VerifyNotationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let message = format!("{} {}: {}", self.layer.label(), py_repr_str(&self.text), self.reason);
        match &self.target {
            None => f.write_str(&message),
            Some(target) => write!(f, "{target} 의 {message} 고치는 명령: `pm-config verify {target} <값>`"),
        }
    }
}

impl From<VerifyNotationError> for crate::exit::EngineError {
    fn from(error: VerifyNotationError) -> Self {
        crate::exit::EngineError::new(VerifyNotationError::TYPE_NAME, error.to_string())
    }
}

/// `_has_line_break` — `str.splitlines()` 가 가르는 글자가 하나라도 있는가(끝의 줄바꿈 하나 포함).
fn has_line_break(text: &str) -> bool {
    !text.is_empty() && py_splitlines(text, false) != [text]
}

/// `parse(text, layer=)` — 빈 값은 None(정하지 않음), 틀린 표기는 오류. 검사 차례: 줄바꿈(앞뒤 공백을 떼기 전) → 빈 값 →
/// 저장소 층의 파이프 문자 → 방법 이름.
pub fn parse(text: Option<&str>, layer: Layer) -> Result<Option<VerifyValue>, VerifyNotationError> {
    let Some(text) = text else { return Ok(None) };
    if has_line_break(text) {
        return Err(VerifyNotationError::new(layer, text, REASON_LINE_BREAK));
    }
    let stripped = py_strip(text);
    if stripped.is_empty() {
        return Ok(None);
    }
    if layer == Layer::Repo && stripped.contains(REPO_CELL_SEPARATOR) {
        return Err(VerifyNotationError::new(layer, text, REASON_REPO_PIPE));
    }
    let (head, rest) = match stripped.split_once(METHOD_SEPARATOR) {
        Some((head, rest)) => (head, Some(rest)),
        None => (stripped, None),
    };
    let method = py_strip(head);
    if method == METHOD_NONE {
        if rest.is_some() {
            return Err(VerifyNotationError::new(layer, text, REASON_NONE_WITH_TEXT));
        }
        return Ok(Some(VerifyValue::None));
    }
    if method == METHOD_COMMAND {
        let command = py_strip(rest.unwrap_or(""));
        if command.is_empty() {
            return Err(VerifyNotationError::new(layer, text, REASON_EMPTY_COMMAND));
        }
        return Ok(Some(VerifyValue::Command(command.to_string())));
    }
    let mut reason = format!("모르는 검증 방법 '{method}'. 쓸 수 있는 값은 `none` 과 `command: <명령>` 이다.");
    if NEXT_VERSION_METHODS.contains(&method) {
        reason.push_str(REASON_NEXT_VERSION);
    }
    Err(VerifyNotationError::new(layer, text, reason))
}

/// `render(value)` — 저장 글(`none` 또는 `command: <명령>`).
pub fn render(value: &VerifyValue) -> String {
    match value {
        VerifyValue::None => METHOD_NONE.to_string(),
        VerifyValue::Command(command) => format!("{METHOD_COMMAND}{METHOD_SEPARATOR} {command}"),
    }
}

/// Python `repo_protection._FACADE_PROG` — 안내 글의 명령 표기(9단계 교체에서 바꾼다). `pm config verify` 와 부트스트랩 검증 절이
/// 같은 글을 쓴다(R5-04 K4).
pub const FACADE_PROG: &str = "pm-config";

/// Python `config_verify._set_commands(target)` — 검증 값을 정하는 두 명령(`none` 과 `command: <명령>`).
pub fn set_commands(target: &str) -> String {
    format!("`{FACADE_PROG} verify {target} none` 또는 `{FACADE_PROG} verify {target} \"command: <명령>\"`")
}

/// `effective(slot_text, repo_text)` — 슬롯 층 다음 저장소 층. 한 층의 값(`none` 포함)이 아래 층을 가린다. 슬롯 글이 틀리면
/// 저장소 글을 읽지 않고 멈춘다.
pub fn effective(slot_text: Option<&str>, repo_text: Option<&str>) -> Result<Resolved, VerifyNotationError> {
    if let Some(value) = parse(slot_text, Layer::Slot)? {
        return Ok(Resolved { value: Some(value), source: Some(Layer::Slot) });
    }
    if let Some(value) = parse(repo_text, Layer::Repo)? {
        return Ok(Resolved { value: Some(value), source: Some(Layer::Repo) });
    }
    Ok(Resolved { value: None, source: None })
}

/// 슬롯 하나의 최근 회귀 기록 판정(Python `regression.SlotRecord`, 값 꼴만). R4-04 `slot_record_state` 가 채운다.
/// `rc` 는 기록의 JSON 값 그대로다(표시는 Python `str()`).
#[derive(Debug, Clone, PartialEq)]
pub enum SlotRecord {
    Green { rc: JValue, head: String },
    Red { rc: JValue, head: String },
    Stale { rc: JValue, reason: String, head: Option<String> },
    Missing,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 기대 글은 Python 3.12 `verify_rules` 실측이다(같은 입력은 비교 자료 `verify_*` 묶음도 본다).
    #[test]
    fn notation_error_text_type_and_target_match_python() {
        let error = parse(Some("user"), Layer::Slot).unwrap_err();
        assert_eq!(
            error.to_string(),
            "슬롯 값 'user': 모르는 검증 방법 'user'. 쓸 수 있는 값은 `none` 과 `command: <명령>` 이다. 사용자 확인은 다음 판에서 받는다."
        );
        let targeted = parse(Some("a|b"), Layer::Repo).unwrap_err().with_target("code");
        assert_eq!(
            targeted.to_string(),
            "code 의 저장소 값 'a|b': 저장소 값에는 파이프 문자(`areas.md` 표 칸 구분자)를 쓸 수 없다. 명령을 저장소 안 스크립트로 감싼다. 고치는 명령: `pm-config verify code <값>`"
        );
        assert_eq!(targeted.target.as_deref(), Some("code"));
        let engine = crate::exit::EngineError::from(targeted);
        assert_eq!(engine.kind, "VerifyNotationError");
        // 줄바꿈 판정은 앞뒤 공백을 떼기 전이고 Python `splitlines` 의 구분 글자 전부다.
        for text in ["a\n", "a\u{2028}b", "\r", "x\u{85}"] {
            assert_eq!(parse(Some(text), Layer::Slot).unwrap_err().reason, REASON_LINE_BREAK, "{text:?}");
        }
        assert_eq!(parse(Some(" \t"), Layer::Repo).unwrap(), None);
        assert_eq!(parse(None, Layer::Repo).unwrap(), None);
        assert_eq!(parse(Some(" command :  pytest -q "), Layer::Slot).unwrap(), Some(VerifyValue::Command("pytest -q".into())));
        assert_eq!(render(&VerifyValue::Command("x".into())), "command: x");
        let resolved = effective(Some(""), Some("none")).unwrap();
        assert_eq!(resolved, Resolved { value: Some(VerifyValue::None), source: Some(Layer::Repo) });
        assert_eq!(Layer::Repo.name(), "repo");
    }
}
