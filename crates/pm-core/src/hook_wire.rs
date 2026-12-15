//! 훅 입력 값의 형 검사와 셸 이름 (Python `cli/hooks.py` 의 `_check_type`·`_check_shell`). 오류 글은 Python `TypeError`·
//! `ValueError` 글과 같고, 훅 진입 명령(R7-07)이 입력 형식 오류(rc 2)로 낸다.

use crate::shell_read::ShellName;
use pm_pycompat::pyjson::{py_repr_value, JValue};

/// 받는 JSON 값의 형(Python 형 이름).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireKind {
    Str,
    Bool,
    Int,
    Dict,
    None,
}

impl WireKind {
    pub fn name(self) -> &'static str {
        match self {
            WireKind::Str => "str",
            WireKind::Bool => "bool",
            WireKind::Int => "int",
            WireKind::Dict => "dict",
            WireKind::None => "None",
        }
    }

    /// Python `isinstance` — bool 은 int 이기도 하다(그 판정은 `check_wire_type` 이 막는다).
    fn holds(self, value: &JValue) -> bool {
        match self {
            WireKind::Str => matches!(value, JValue::Str(_)),
            WireKind::Bool => matches!(value, JValue::Bool(_)),
            WireKind::Int => matches!(value, JValue::Int(_) | JValue::BigInt(_) | JValue::Bool(_)),
            WireKind::Dict => matches!(value, JValue::Obj(_)),
            WireKind::None => matches!(value, JValue::Null),
        }
    }
}

/// 훅 입력 형식 오류(Python 예외 종류와 글).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WireError {
    Type(String),
    Value(String),
}

impl WireError {
    pub fn message(&self) -> &str {
        match self {
            WireError::Type(message) | WireError::Value(message) => message,
        }
    }
}

impl std::fmt::Display for WireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for WireError {}

/// `name` 값이 `expected` 형 가운데 하나인가. bool 은 `Bool` 을 주지 않으면 `Int` 로 받지 않는다. 글은
/// `{name} 은 {형들 "/" 이음} 여야 한다: {repr}`.
pub fn check_wire_type(name: &str, value: &JValue, expected: &[WireKind]) -> Result<(), WireError> {
    let held = expected.iter().any(|kind| kind.holds(value));
    let bool_as_int = matches!(value, JValue::Bool(_)) && !expected.contains(&WireKind::Bool);
    if held && !bool_as_int {
        return Ok(());
    }
    let names: Vec<&str> = expected.iter().map(|kind| kind.name()).collect();
    Err(WireError::Type(format!("{name} 은 {} 여야 한다: {}", names.join("/"), py_repr_value(value))))
}

/// 어댑터가 넘긴 셸 값 — 정해진 넷만 받는다.
pub fn wire_shell(value: &JValue) -> Result<ShellName, WireError> {
    check_wire_type("shell", value, &[WireKind::Str])?;
    let text = value.as_str().unwrap_or_default();
    ShellName::parse(text).ok_or_else(|| {
        let names: Vec<&str> = ShellName::ALL.iter().map(|name| name.as_str()).collect();
        WireError::Value(format!("셸 값은 {} 중 하나여야 한다: {}", pm_pycompat::pyfmt::py_repr_str_list(&names), py_repr_value(value)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Python 시험 `test_s10_context_api.py::test_shell_value_is_required_and_closed` 의 닫힌 값·형 오류 절반과 형 글 실측.
    #[test]
    fn types_and_shell_names_are_closed() {
        let text = |s: &str| JValue::Str(s.into());
        assert_eq!(check_wire_type("main_thread", &JValue::Int(1), &[WireKind::Bool]), Err(WireError::Type("main_thread 은 bool 여야 한다: 1".into())));
        assert_eq!(check_wire_type("model", &JValue::Float(1.5), &[WireKind::Str, WireKind::None]), Err(WireError::Type("model 은 str/None 여야 한다: 1.5".into())));
        assert_eq!(check_wire_type("tokens", &JValue::Bool(true), &[WireKind::Int]), Err(WireError::Type("tokens 은 int 여야 한다: True".into())));
        assert_eq!(check_wire_type("x", &JValue::Arr(vec![text("a")]), &[WireKind::Dict, WireKind::None]), Err(WireError::Type("x 은 dict/None 여야 한다: ['a']".into())));
        assert_eq!(check_wire_type("tokens", &JValue::Int(3), &[WireKind::Int]), Ok(()));
        assert_eq!(check_wire_type("flag", &JValue::Bool(false), &[WireKind::Bool, WireKind::Int]), Ok(()));
        assert_eq!(check_wire_type("model", &JValue::Null, &[WireKind::Str, WireKind::None]), Ok(()));
        assert_eq!(check_wire_type("context", &JValue::Obj(vec![]), &[WireKind::Dict]), Ok(()));
        for name in ["bash", "powershell", "cmd", "unknown"] {
            assert_eq!(wire_shell(&text(name)).map(ShellName::as_str), Ok(name));
        }
        assert_eq!(wire_shell(&JValue::Null), Err(WireError::Type("shell 은 str 여야 한다: None".into())));
        let closed = |shown: &str| WireError::Value(format!("셸 값은 ['bash', 'cmd', 'powershell', 'unknown'] 중 하나여야 한다: {shown}"));
        assert_eq!(wire_shell(&text("")), Err(closed("''")));
        assert_eq!(wire_shell(&text("zsh")), Err(closed("'zsh'")));
        assert_eq!(wire_shell(&text("Bash")), Err(closed("'Bash'")));
    }
}
