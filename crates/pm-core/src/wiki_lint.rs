//! family wiki scope 값 규칙 (Python `app/wiki_lint.py` 의 `FAMILY_SCOPE_DEFAULT`·`_FAMILY_SCOPE_RE`·`family_scope`).
//!
//! lint 의 나머지(`lint_scopes` 등)는 R2-12 가 이 파일에 더한다.

use pm_pycompat::pyfmt::py_strip;
use pm_pycompat::pyyaml::Value;

/// `family_scope` 가 없거나 빈 값일 때(`FAMILY_SCOPE_DEFAULT`).
pub const FAMILY_SCOPE_DEFAULT: &str = "shared";

/// `_FAMILY_SCOPE_RE.match(text)`(`^[A-Za-z0-9_-]+$`) — `$` 는 끝 줄바꿈 하나 앞에서도 맞는다.
pub fn valid_family_scope(text: &str) -> bool {
    let text = text.strip_suffix('\n').unwrap_or(text);
    !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// `family_scope(fm)` — 글이 아니면 기본값, 글이면 앞뒤 공백을 뗀 값(비면 기본값).
pub fn family_scope(fm: &Value) -> String {
    match fm.get("family_scope") {
        Some(Value::Str(raw)) => {
            let value = py_strip(raw);
            if value.is_empty() { FAMILY_SCOPE_DEFAULT.to_string() } else { value.to_string() }
        }
        _ => FAMILY_SCOPE_DEFAULT.to_string(),
    }
}
