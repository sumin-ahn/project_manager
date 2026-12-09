//! PyYAML `Resolver` 의 암묵 규칙(YAML 1.1) — 평문 스칼라 글자가 어떤 타입으로 읽히는가.
//!
//! 패턴은 `resolver.py` 의 정규식을 그대로 옮겼다(verbose 공백 제거). 파이썬 `$` 는 문자열 끝 또는
//! 끝 개행 하나 앞에서 맞으므로 `py_fullmatch` 가 그 규칙을 따른다.

use regex::Regex;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImplicitTag {
    Null,
    Bool,
    Int,
    Float,
    Timestamp,
    Merge,
    Value,
    Yaml,
    Str,
}

impl ImplicitTag {
    /// `!!<suffix>` 표기 (`tag:yaml.org,2002:<suffix>`).
    pub fn suffix(self) -> &'static str {
        match self {
            ImplicitTag::Null => "null",
            ImplicitTag::Bool => "bool",
            ImplicitTag::Int => "int",
            ImplicitTag::Float => "float",
            ImplicitTag::Timestamp => "timestamp",
            ImplicitTag::Merge => "merge",
            ImplicitTag::Value => "value",
            ImplicitTag::Yaml => "yaml",
            ImplicitTag::Str => "str",
        }
    }
}

struct Patterns {
    bool_: Regex,
    float: Regex,
    int: Regex,
    merge: Regex,
    null: Regex,
    timestamp: Regex,
    value: Regex,
    yaml: Regex,
}

fn patterns() -> &'static Patterns {
    static P: OnceLock<Patterns> = OnceLock::new();
    P.get_or_init(|| Patterns {
        bool_: Regex::new(
            r"^(?:yes|Yes|YES|no|No|NO|true|True|TRUE|false|False|FALSE|on|On|ON|off|Off|OFF)$",
        )
        .unwrap(),
        float: Regex::new(
            r"^(?:[-+]?(?:[0-9][0-9_]*)\.[0-9_]*(?:[eE][-+][0-9]+)?|\.[0-9][0-9_]*(?:[eE][-+][0-9]+)?|[-+]?[0-9][0-9_]*(?::[0-5]?[0-9])+\.[0-9_]*|[-+]?\.(?:inf|Inf|INF)|\.(?:nan|NaN|NAN))$",
        )
        .unwrap(),
        int: Regex::new(
            r"^(?:[-+]?0b[0-1_]+|[-+]?0[0-7_]+|[-+]?(?:0|[1-9][0-9_]*)|[-+]?0x[0-9a-fA-F_]+|[-+]?[1-9][0-9_]*(?::[0-5]?[0-9])+)$",
        )
        .unwrap(),
        merge: Regex::new(r"^(?:<<)$").unwrap(),
        null: Regex::new(r"^(?:~|null|Null|NULL|)$").unwrap(),
        timestamp: Regex::new(
            r"^(?:[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]|[0-9][0-9][0-9][0-9]-[0-9][0-9]?-[0-9][0-9]?(?:[Tt]|[ \t]+)[0-9][0-9]?:[0-9][0-9]:[0-9][0-9](?:\.[0-9]*)?(?:[ \t]*(?:Z|[-+][0-9][0-9]?(?::[0-9][0-9])?))?)$",
        )
        .unwrap(),
        value: Regex::new(r"^(?:=)$").unwrap(),
        yaml: Regex::new(r"^(?:!|&|\*)$").unwrap(),
    })
}

/// 파이썬 `re.match(r'^...$', s)` — `$` 는 끝 또는 마지막 `\n` 바로 앞에서 맞는다.
pub(crate) fn py_fullmatch(re: &Regex, s: &str) -> bool {
    re.is_match(s) || s.strip_suffix('\n').is_some_and(|t| re.is_match(t))
}

/// `Resolver.resolve(ScalarNode, value, (True, False))` — 평문 스칼라가 읽히는 타입.
pub fn resolve_plain(value: &str) -> ImplicitTag {
    let p = patterns();
    let first = value.chars().next();
    // 첫 글자별 후보 목록 — 등록 순서(bool, float, int, merge, null, timestamp, value, yaml)를 지킨다.
    let mut candidates: Vec<(ImplicitTag, &Regex)> = Vec::new();
    match first {
        None => candidates.push((ImplicitTag::Null, &p.null)),
        Some(c) => {
            if "yYnNtTfFoO".contains(c) {
                candidates.push((ImplicitTag::Bool, &p.bool_));
            }
            if "-+0123456789.".contains(c) {
                candidates.push((ImplicitTag::Float, &p.float));
            }
            if "-+0123456789".contains(c) {
                candidates.push((ImplicitTag::Int, &p.int));
            }
            if c == '<' {
                candidates.push((ImplicitTag::Merge, &p.merge));
            }
            if "~nN".contains(c) {
                candidates.push((ImplicitTag::Null, &p.null));
            }
            if c.is_ascii_digit() {
                candidates.push((ImplicitTag::Timestamp, &p.timestamp));
            }
            if c == '=' {
                candidates.push((ImplicitTag::Value, &p.value));
            }
            if "!&*".contains(c) {
                candidates.push((ImplicitTag::Yaml, &p.yaml));
            }
        }
    }
    for (tag, re) in candidates {
        if py_fullmatch(re, value) {
            return tag;
        }
    }
    ImplicitTag::Str
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_yaml11_plain_scalars() {
        assert_eq!(resolve_plain(""), ImplicitTag::Null);
        assert_eq!(resolve_plain("~"), ImplicitTag::Null);
        assert_eq!(resolve_plain("null"), ImplicitTag::Null);
        assert_eq!(resolve_plain("yes"), ImplicitTag::Bool);
        assert_eq!(resolve_plain("Off"), ImplicitTag::Bool);
        assert_eq!(resolve_plain("no"), ImplicitTag::Bool);
        assert_eq!(resolve_plain("0123"), ImplicitTag::Int);
        assert_eq!(resolve_plain("1_000"), ImplicitTag::Int);
        assert_eq!(resolve_plain("1:30"), ImplicitTag::Int);
        assert_eq!(resolve_plain("0x1F"), ImplicitTag::Int);
        assert_eq!(resolve_plain("1.5"), ImplicitTag::Float);
        assert_eq!(resolve_plain(".inf"), ImplicitTag::Float);
        assert_eq!(resolve_plain("2026-06-27"), ImplicitTag::Timestamp);
        assert_eq!(resolve_plain("2026-06-27T14:14:07+00:00"), ImplicitTag::Timestamp);
        assert_eq!(resolve_plain("T-0001"), ImplicitTag::Str);
        assert_eq!(resolve_plain("1.2.3"), ImplicitTag::Str);
        assert_eq!(resolve_plain("<<"), ImplicitTag::Merge);
        assert_eq!(resolve_plain("="), ImplicitTag::Value);
        // 파이썬 `$` 는 끝 개행 앞에서도 맞는다.
        assert_eq!(resolve_plain("true\n"), ImplicitTag::Bool);
    }
}
