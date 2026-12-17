//! JSONC 주석 가리기와 끝 쉼표 지우기 (Python `domain/jsonc.py` 의 `_mask_jsonc_comments`, `_strip_jsonc_trailing_commas`).
//!
//! 두 함수는 글자(코드 포인트) 단위이고 길이를 바꾸지 않는다: 주석은 같은 수의 공백(블록 주석 안 줄바꿈은 그대로), 끝 쉼표는 공백
//! 하나다. 문자열 안(`"…"`, 역슬래시 짝 포함)의 `//`·`,` 는 건드리지 않는다. 키 경로 편집(`_jsonc_set_value` 등)은 7단계 몫이다.

use pm_pycompat::pyfmt::py_isspace;

/// `_mask_jsonc_comments(text)` — `//…` 와 `/* … */` 를 같은 길이 공백으로(줄바꿈 보존).
pub fn mask_jsonc_comments(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let length = chars.len();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    let mut in_string = false;
    while index < length {
        let c = chars[index];
        if in_string {
            out.push(c);
            if c == '\\' && index + 1 < length {
                out.push(chars[index + 1]);
                index += 2;
                continue;
            }
            if c == '"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if c == '"' {
            in_string = true;
            out.push(c);
            index += 1;
            continue;
        }
        if c == '/' && chars.get(index + 1) == Some(&'/') {
            while index < length && chars[index] != '\n' {
                out.push(' ');
                index += 1;
            }
            continue;
        }
        if c == '/' && chars.get(index + 1) == Some(&'*') {
            while index < length && !(chars[index] == '*' && chars.get(index + 1) == Some(&'/')) {
                out.push(if chars[index] == '\n' { '\n' } else { ' ' });
                index += 1;
            }
            if index < length {
                out.push_str("  ");
                index += 2;
            }
            continue;
        }
        out.push(c);
        index += 1;
    }
    out
}

/// `_strip_jsonc_trailing_commas(text)` — `}`·`]` 앞(공백만 사이)의 쉼표를 공백 하나로.
pub fn strip_jsonc_trailing_commas(text: &str) -> String {
    let mut out: Vec<char> = text.chars().collect();
    let length = out.len();
    let mut index = 0;
    let mut in_string = false;
    let mut comma: Option<usize> = None;
    while index < length {
        let c = out[index];
        if in_string {
            if c == '\\' && index + 1 < length {
                index += 2;
                continue;
            }
            if c == '"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if c == '"' {
            in_string = true;
            comma = None;
        } else if c == ',' {
            comma = Some(index);
        } else if !py_isspace(c) {
            if let (true, Some(at)) = (c == '}' || c == ']', comma) {
                out[at] = ' ';
            }
            comma = None;
        }
        index += 1;
    }
    out.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `test_jsonc_syntax_transforms_preserve_offsets`(옮김) — 길이 보존, 문자열 안 `//`·`,`, 블록 주석의 줄바꿈 보존, 끝 쉼표(배열·객체·
    /// 주석 뒤), 깨진 이스케이프 끝(Python 결과 그대로).
    #[test]
    fn masks_comments_and_strips_trailing_commas_in_place() {
        let text = "{\n  \"$schema\": \"https://x//y\", // 주석\n  /* a\n b */ \"k\": [1, 2,],\n  \"s\": \"a,]\",\n}";
        let masked = mask_jsonc_comments(text);
        assert_eq!(masked.chars().count(), text.chars().count());
        assert_eq!(masked, "{\n  \"$schema\": \"https://x//y\",      \n      \n      \"k\": [1, 2,],\n  \"s\": \"a,]\",\n}");
        let stripped = strip_jsonc_trailing_commas(&masked);
        assert_eq!(stripped.chars().count(), text.chars().count());
        assert_eq!(stripped, "{\n  \"$schema\": \"https://x//y\",      \n      \n      \"k\": [1, 2 ],\n  \"s\": \"a,]\" \n}");
        assert_eq!(mask_jsonc_comments("\"a\\\"//\" // x"), "\"a\\\"//\"     ");
        assert_eq!(mask_jsonc_comments("/* 열린 채"), "       ");
        assert_eq!(strip_jsonc_trailing_commas("[1,\u{3000}]"), "[1 \u{3000}]");
        assert_eq!(strip_jsonc_trailing_commas("[\"a\\"), "[\"a\\");
    }
}
